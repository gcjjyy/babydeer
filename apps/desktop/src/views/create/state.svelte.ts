/** What a new archive is made of and how, or what existing ones are converted to. */
import type {
  CreateOptions,
  FormatInfo,
  JobRequest,
  JobResult,
  KindShare,
  PathInfo,
  SelfExtractor,
} from "$lib/api/types";
import type { App } from "$lib/app.svelte";
import { t } from "$lib/i18n/index.svelte";
import { JobRunner } from "$lib/jobs/runner.svelte";
import { ListModel } from "$lib/list/model.svelte";
import { fileName, joinPath, parentFolder } from "$lib/paths";
import type { Destination } from "$lib/places";
import {
  allPresets,
  areSame,
  fitTo,
  optionsOf,
  parsePatterns,
  parseSize,
  whyNotFile,
  type NameProblem,
} from "./options";

export interface Item {
  path: string;
  name: string;
}

/** Choices that are made for every format anew, as no two have the same methods. */
type Special = Pick<CreateOptions, "method" | "cipher" | "solid" | "extra">;
const NOTHING_SPECIAL: Special = { method: null, cipher: null, solid: null, extra: {} };

/** How many times the backend is asked at once, so that files need not wait for a folder. */
const QUESTIONS = 8;

export class CreateState {
  readonly runner: JobRunner;
  readonly list = new ListModel<Item>();
  /** Everything that has been chosen, even if the format does not have it. */
  options: CreateOptions;
  /** Size of the parts as it is being typed; null if one of the usual sizes was chosen. */
  ownSize: string | null = $state(null);
  password = $state("");
  savedPassword: { id: string; name: string } | null = $state.raw(null);
  loadingPasswords = $state(false);
  /** What becomes of the password of a converted archive. */
  newPassword: "keep" | "none" | "set" = $state("keep");
  comment = $state("");
  /** Patterns of files to leave out, separated by commas. */
  exclude = $state("");
  each = $state(false);
  selfExtractor: SelfExtractor | null = $state.raw(null);
  destination: Destination;
  /** What the user calls the archive, without the extension; null for the suggestion. */
  ownName: string | null = $state(null);

  /** What is in the files, by path. Folders can take a while to be counted. */
  infos: ReadonlyMap<string, PathInfo> = $state.raw(new Map());

  #items: readonly Item[] = $state.raw([]);
  /** Path of a file that does not exist yet. */
  #suggested = $state("");
  #special = new Map<string, Special>();

  constructor(
    readonly app: App,
    readonly converting: boolean,
  ) {
    const { create } = app.settings;
    this.runner = new JobRunner(app.backend);
    this.options = $state.raw(optionsOf(create));
    this.destination = $state.raw(create.destination);
    this.exclude = create.exclude.join(", ");
  }

  get items(): readonly Item[] {
    return this.#items;
  }

  readonly format: FormatInfo = $derived.by(() => {
    const format = this.app.format(this.options.format);
    return format?.write ? format : this.app.format("zip")!;
  });

  /** Settings of the self-extracting program, if there will be one. */
  readonly program: SelfExtractor | null = $derived(this.each ? null : this.selfExtractor);

  /** What the new archive will really have. */
  readonly fitted: CreateOptions = $derived.by(() => {
    const { ownSize, options } = this;
    const volumeSize = ownSize === null ? options.volumeSize : parseSize(ownSize);
    const fitted = fitTo(this.format, { ...options, volumeSize });
    return this.program ? { ...fitted, volumeSize: null } : fitted;
  });

  readonly presets = $derived.by(() =>
    allPresets(optionsOf(this.app.settings.create), this.app.settings.presets),
  );

  /** The preset that would lead to the same archive, or null. */
  readonly preset: string | null = $derived.by(() => {
    const same = this.presets.find(({ options }) => {
      const format = this.app.format(options.format);
      return format?.write && areSame(fitTo(format, options), this.fitted);
    });
    return same?.id ?? null;
  });

  readonly shares: KindShare[] = $derived.by(() => {
    const shares = new Map<string, KindShare>();
    for (const { path } of this.#items) {
      for (const { kind, files, size } of this.infos.get(path)?.kinds ?? []) {
        const share = shares.get(kind) ?? { kind, files: 0, size: 0 };
        shares.set(kind, { kind, files: share.files + files, size: share.size + size });
      }
    }
    return [...shares.values()];
  });

  /** The folder all of them are in, or null if there are several. */
  readonly beside: string | null = $derived.by(() => {
    const folders = new Set(this.#items.map((item) => parentFolder(item.path)));
    return folders.size === 1 ? [...folders][0]! : null;
  });

  get canEncrypt(): boolean {
    return this.format.write!.ciphers.length > 0;
  }

  get hasPassword(): boolean {
    return this.savedPassword !== null || this.password !== "";
  }

  selectPassword(saved: { id: string; name: string } | null): void {
    this.runner.settle();
    this.password = "";
    this.savedPassword = saved;
  }

  get extension(): string {
    return this.program ? "exe" : this.format.extensions[0]!;
  }

  /** Name of the archive without the extension. */
  get name(): string {
    const suggested = fileName(this.#suggested);
    const extension = `.${this.format.extensions[0]!}`;
    return this.ownName ?? suggested.slice(0, suggested.length - extension.length);
  }

  /** Whether there are several archives instead of one with a name. */
  get several(): boolean {
    return this.converting || this.each;
  }

  get nameProblem(): NameProblem | null {
    return this.several ? null : whyNotFile(this.name, this.app.startup.platform);
  }

  /** The format holds a single file, and there are more. */
  readonly tooMany: boolean = $derived.by(() => {
    if (this.format.write!.multipleFiles || this.converting) return false;
    const folder = this.#items.some((item) => this.infos.get(item.path)?.folder);
    return folder || (this.#items.length > 1 && !this.each);
  });

  readonly ready: boolean = $derived.by(() => {
    const passwordMissing =
      this.converting && this.canEncrypt && this.newPassword === "set" && !this.hasPassword;
    const sizeMissing = this.ownSize !== null && parseSize(this.ownSize) === null;
    return (
      this.#items.length > 0 &&
      this.nameProblem === null &&
      !this.tooMany &&
      !this.loadingPasswords &&
      !passwordMissing &&
      !(sizeMissing && this.format.write!.volumes && !this.program)
    );
  });

  // Files

  /** Returns how many of them can be added; converting takes only archives. */
  count(paths: string[]): number {
    return this.#new(paths).length;
  }

  #new(paths: string[]): string[] {
    const known = new Set(this.#items.map((item) => item.path));
    return [...new Set(paths)].filter(
      (path) => !known.has(path) && (!this.converting || this.app.isArchive(path)),
    );
  }

  async add(paths: string[]): Promise<void> {
    const added = this.#new(paths);
    if (added.length === 0 || this.runner.running) return;
    this.runner.settle();
    this.#show([...this.#items, ...added.map((path) => ({ path, name: fileName(path) }))]);
    void this.#inspect(added);
    await this.#suggest();
  }

  removeSelected(): void {
    const selected = new Set(this.list.selection);
    if (selected.size === 0 || this.runner.running) return;
    this.runner.settle();
    const { active } = this.list;
    this.#show(this.#items.filter((item) => !selected.has(item)));
    // The next one takes its place, so that several can be removed one after another.
    if (this.#items.length > 0) this.list.select(Math.min(active, this.#items.length - 1));
    if (this.#items.length < 2) this.each = false;
    void this.#suggest();
  }

  #show(items: readonly Item[]): void {
    this.#items = items;
    this.list.show(items);
  }

  async #inspect(paths: string[]): Promise<void> {
    const size = Math.ceil(paths.length / QUESTIONS);
    const groups = Array.from({ length: Math.ceil(paths.length / size) }, (_, i) =>
      paths.slice(i * size, (i + 1) * size),
    );
    const ask = async (group: string[]) => {
      const infos = await this.app.backend.inspect(group);
      this.infos = new Map([...this.infos, ...infos.map((info) => [info.path, info] as const)]);
    };
    await Promise.all(groups.map(ask));
  }

  async #suggest(): Promise<void> {
    const paths = this.#items.map((item) => item.path);
    if (this.converting || paths.length === 0) return;
    const { id } = this.format;
    const suggested = await this.app.backend.suggestOutput(paths, id);
    // Something else may have been chosen in the meantime.
    if (id === this.format.id) this.#suggested = suggested;
  }

  // Choices

  change(change: Partial<CreateOptions>): void {
    this.runner.settle();
    this.options = { ...this.options, ...change };
  }

  chooseFormat(id: string): void {
    this.#leaveFormat();
    this.change({ format: id, ...(this.#special.get(id) ?? NOTHING_SPECIAL) });
    if (!this.format.write!.selfExtracting) this.selfExtractor = null;
    void this.#suggest();
  }

  applyPreset(options: CreateOptions): void {
    this.#leaveFormat();
    this.change(options);
    this.ownSize = null;
    if (!this.format.write!.selfExtracting) this.selfExtractor = null;
    void this.#suggest();
  }

  #leaveFormat(): void {
    const { format, method, cipher, solid, extra } = this.options;
    this.#special.set(format, { method, cipher, solid, extra });
  }

  async savePreset(name: string, inMenu: boolean): Promise<void> {
    const preset = { name, options: this.fitted, inMenu };
    // If there is one with this name, saving it has just failed.
    const others = this.app.settings.presets.filter((other) => other.name !== name);
    await this.app.changeSettings({ presets: [...others, preset] });
  }

  // The job

  request(): JobRequest {
    const archives = this.#items.map((item) => item.path);
    const folder = this.destination.kind === "folder" ? this.destination.path : null;
    const savedPassword = this.canEncrypt ? (this.savedPassword?.id ?? null) : null;
    const password =
      this.canEncrypt && !savedPassword && this.password !== "" ? this.password : null;
    const options = this.fitted;
    if (this.converting) {
      const kind = this.canEncrypt ? this.newPassword : "none";
      return {
        kind: "convert",
        archives,
        destination: folder,
        options,
        password: null,
        newPassword:
          kind !== "set"
            ? { kind }
            : savedPassword
              ? { kind: "saved", id: savedPassword }
              : { kind, password: password ?? "" },
        conflicts: "ask",
      };
    }
    const beside = folder ?? parentFolder(archives[0]!);
    return {
      kind: "create",
      inputs: archives,
      output: this.each ? folder : joinPath(beside, `${this.name.trim()}.${this.extension}`),
      each: this.each,
      options,
      password,
      savedPassword,
      comment: this.format.write!.comment && this.comment.trim() ? this.comment : null,
      exclude: parsePatterns(this.exclude),
      selfExtracting: this.program,
      conflicts: "ask",
    };
  }

  async start(): Promise<JobResult | null> {
    if (!this.ready || this.runner.running) return null;
    const request = this.request();
    const single = request.kind === "create" && !request.each;
    const name = single ? fileName(request.output!) : this.title;
    return this.runner.run(request, name);
  }

  get title(): string {
    return t(this.converting ? "create.titleConvert" : "create.title");
  }
}
