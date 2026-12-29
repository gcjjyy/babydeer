/** The window: what it shows, the settings, and how to get from one view to another. */
import { createContext } from "svelte";
import { ArchiveState } from "../views/archive/state.svelte";
import type {
  Backend,
  FormatInfo,
  Intent,
  JobRequest,
  JobResult,
  Settings,
  Startup,
} from "./api/types";
import { asProblem } from "./api/problem";
import { setLanguage, t } from "./i18n/index.svelte";
import { bestLanguage } from "./i18n/language";
import { languages } from "./i18n/messages";
import { isBusy } from "./jobs/job.svelte";
import { JobQueue } from "./jobs/queue.svelte";
import { FIRST_VOLUME_EXTENSION, kindOf } from "./kinds";
import type { HashSource } from "../views/hash/state.svelte";
import { setPlaces } from "./places";
import { preferences } from "./preferences.svelte";
import { setPlatform } from "./shortcuts";

export type View =
  /** `archives` are several at once, about which the user is asked. */
  | { name: "start"; archives?: string[]; extractTo?: string[] }
  | { name: "queue" }
  | { name: "archive"; archive: ArchiveState }
  /** A new archive from these files. */
  | { name: "create"; inputs: string[] }
  /** The same choices for repacking existing archives. */
  | { name: "convert"; archives: string[] }
  /** Checksums. */
  | { name: "hash"; source: HashSource }
  | { name: "settings"; page: string | null }
  | { name: "setup" }
  /** The small window for jobs from the right-click menu. */
  | { name: "task"; request: JobRequest };

export class App {
  settings: Settings;
  readonly queue: JobQueue;
  /** The window is to be closed, but something in it would be lost. */
  closing = $state(false);
  /** The last one is visible, the ones before it are where "back" leads. */
  #views: View[] = $state.raw([{ name: "start" }]);
  /** Settled when all settings are saved, or could not be. */
  #saved: Promise<void> = Promise.resolve();

  constructor(
    readonly backend: Backend,
    readonly startup: Startup,
  ) {
    this.settings = $state.raw(startup.settings);
    this.queue = new JobQueue(backend, () => this.settings.remember);
    setPlatform(startup.platform);
    setPlaces(startup.places);
  }

  /** Everything that has to be there before the first view is drawn. */
  static async start(backend: Backend): Promise<App> {
    const app = new App(backend, await backend.startup());
    await app.applyLanguage();
    app.follow(app.startup.intent);
    backend.onIntent((intent) => app.follow(intent));
    backend.onClose(() => app.#mayClose());
    return app;
  }

  get view(): View {
    return this.#views.at(-1)!;
  }

  get canGoBack(): boolean {
    return this.#views.length > 1;
  }

  /** Shows a view on top of the current one, which `back` returns to. */
  show(view: View): void {
    // Settings that are opened once more are only another page of them.
    const again = view.name === "settings" && this.view.name === "settings";
    this.#replaceViews([...(again ? this.#views.slice(0, -1) : this.#views), view]);
  }

  back(): void {
    if (this.canGoBack) this.#replaceViews(this.#views.slice(0, -1));
  }

  home(): void {
    this.#replaceViews([{ name: "start" }]);
  }

  /** An archive with files that were changed in other programs and not saved in it yet. */
  get unsaved(): ArchiveState | null {
    for (const view of this.#views) {
      if (view.name !== "archive" || !view.archive.canEdit) continue;
      if (view.archive.changedEntries.length > 0) return view.archive;
    }
    return null;
  }

  #mayClose(): boolean {
    this.closing = isBusy() || this.unsaved !== null;
    return !this.closing;
  }

  /** Closes the window, or asks first if something would be lost. */
  close(): void {
    if (this.#mayClose()) void this.backend.closeWindow();
  }

  /** Only finish the window the user left idle. Queues and task windows
   * have their own completion controls. */
  afterExtraction(view: View, result: JobResult | null): void {
    if (
      !this.settings.extract.closeWindow ||
      result?.outcome !== "done" ||
      !result.fullyExtracted ||
      this.view !== view ||
      this.closing ||
      isBusy() ||
      this.unsaved ||
      this.queue.active ||
      this.queue.retryCount ||
      this.queue.waiting.length ||
      this.#views.some((v) => v.name !== "archive" && v.name !== "start")
    )
      return;
    this.close();
  }

  /** Opens an archive, in a new window if a job is running in this one. */
  openArchive(path: string): void {
    if (isBusy()) return void this.backend.newWindow({ kind: "open", path });
    const archive = new ArchiveState(this, path);
    this.#replaceViews([{ name: "start" }, { name: "archive", archive }]);
    void archive.open();
  }

  /** Opens an archive, or asks what to do with several of them. */
  openArchives(paths: string[]): void {
    if (paths.length > 0) this.follow({ kind: "archives", paths });
  }

  /** Opens the first archive here and the others in windows of their own. */
  openEach([first, ...others]: string[]): void {
    if (first) this.openArchive(first);
    for (const path of others) void this.backend.newWindow({ kind: "open", path });
  }

  async chooseArchive(): Promise<void> {
    const title = t("common.openArchive");
    this.openArchives(await this.backend.chooseFiles({ title, multiple: true, archives: true }));
  }

  async chooseFilesToCompress(): Promise<void> {
    const title = t("common.compressFiles");
    const inputs = await this.backend.chooseFiles({ title, multiple: true, archives: false });
    if (inputs.length > 0) this.follow({ kind: "create", inputs });
  }

  /** Null if the user did not choose anything. The folder is offered again later. */
  async chooseFolder(title: string, start: string | null): Promise<string | null> {
    const path = await this.backend.chooseFolder({ title, start });
    if (path && this.settings.remember) preferences.rememberFolder(path);
    return path;
  }

  follow(intent: Intent): void {
    if (isBusy()) return void this.backend.newWindow(intent);
    switch (intent.kind) {
      case "home":
        return this.home();
      case "open":
        return this.openArchive(intent.path);
      case "archives":
        if (intent.paths.length === 1) return this.openArchive(intent.paths[0]!);
        return this.#replaceViews([{ name: "start", archives: intent.paths }]);
      case "extract-to":
        return this.show({ name: "start", extractTo: intent.archives });
      case "create":
        return this.show({ name: "create", inputs: intent.inputs });
      case "convert":
        return this.show({ name: "convert", archives: intent.archives });
      case "hash":
        return this.show({ name: "hash", source: { files: intent.files } });
      case "settings":
        return this.show({ name: "settings", page: intent.page });
      case "setup":
        return this.#replaceViews([{ name: "setup" }]);
      case "task":
        return this.#replaceViews([{ name: "task", request: intent.request }]);
    }
  }

  #replaceViews(views: View[]): void {
    for (const view of this.#views) {
      if (view.name === "archive" && !views.includes(view)) view.archive.close();
    }
    // Opening several archives or picking a destination is a one-time action.
    // Going Back to Start must not offer the same files or run them again.
    this.#views = views.map((view, index) =>
      view.name === "start" && index + 1 < views.length ? { name: "start" } : view,
    );
  }

  // Settings

  /** Applies a change at once and saves it. */
  async changeSettings(change: Partial<Settings>): Promise<void> {
    this.settings = { ...this.settings, ...change };
    if ("language" in change) await this.applyLanguage();
    if (change.remember === false) await this.forgetRecent();
    // One after another, so that what was saved later cannot be overtaken by something older.
    this.#saved = this.#saved
      .catch(() => {})
      .then(async () => {
        try {
          await this.backend.saveSettings(this.settings);
        } catch (error) {
          // Declining native consent leaves automatic installation disabled.
          if (this.settings.autoInstallUpdates && asProblem(error).code === "cancelled") {
            this.settings = { ...this.settings, autoInstallUpdates: false };
            await this.backend.saveSettings(this.settings);
          } else throw error;
        }
      });
    await this.#saved;
  }

  /** Settings that were read from a file and are saved already. */
  async adoptSettings(settings: Settings): Promise<void> {
    this.settings = settings;
    if (!settings.remember) this.queue.clearHistory();
    await this.applyLanguage();
  }

  async forgetRecent(): Promise<void> {
    this.queue.clearHistory();
    preferences.forgetFolders();
    await this.backend.clearRecent();
  }

  async applyLanguage(): Promise<void> {
    await setLanguage(this.settings.language ?? bestLanguage(this.startup.locales, languages));
  }

  // Formats

  format(id: string): FormatInfo | undefined {
    return this.startup.formats.find((format) => format.id === id);
  }

  /**
   * Whether a file looks like an archive Baby Deer can open. Many documents are ZIP archives
   * as well, but nobody drops a letter to see how it is stored.
   */
  isArchive(path: string): boolean {
    const kind = kindOf(path);
    if (kind === "document") return false;
    if (kind === "archive" && path.endsWith(`.${FIRST_VOLUME_EXTENSION}`)) return true;
    const name = path.toLowerCase();
    return this.startup.formats.some((format) =>
      format.extensions.some((extension) => name.endsWith(`.${extension}`)),
    );
  }
}

export const [getApp, setApp] = createContext<App>();
