/** The settings as they are being changed. Everything takes effect at once. */
import { createContext } from "svelte";
import { asProblem } from "$lib/api/problem";
import type { Association, Problem, Settings, SystemChange, SystemState } from "$lib/api/types";
import type { App } from "$lib/app.svelte";
import { Passwords } from "./passwords.svelte";
import { findSettings, PAGE_IDS, PAGES, type PageId, type SettingId } from "./pages";

/** What was there before something that is hard to do again by hand. */
interface Before {
  settings: Settings;
  system: SystemChange | null;
}

export class SettingsState {
  page: PageId = $state("general");
  query = $state("");
  readonly passwords: Passwords;
  problem: Problem | null = $state.raw(null);
  /** File types the system wants to be told about by the user. */
  refused: Association[] = $state.raw([]);
  menuFailed = $state(false);

  #system: SystemState | null = $state.raw(null);
  /** What the system has been asked for and has not answered yet. */
  #wanted: SystemChange | null = $state.raw(null);
  #asking = false;
  #before: Before | null = $state.raw(null);

  constructor(
    readonly app: App,
    page: string | null,
  ) {
    this.passwords = new Passwords(app.backend);
    this.page = PAGE_IDS.find((id) => id === page) ?? "general";
    void app.backend.systemState().then((system) => (this.#system = system));
  }

  get settings(): Settings {
    return this.app.settings;
  }

  open(page: PageId): void {
    this.query = "";
    this.#before = null;
    this.page = page;
  }

  // Search

  /** Settings that fit what is being searched for; null if nothing is. */
  readonly found: Set<SettingId> | null = $derived.by(() =>
    this.query.trim() === ""
      ? null
      : findSettings(
          this.query,
          this.app.startup.platform,
          this.app
            .format(this.settings.create.format)
            ?.write?.methods.filter((method) => method.levels)
            .map((method) => method.name),
        ),
  );

  readonly foundPages: PageId[] = $derived.by(() =>
    PAGE_IDS.filter((page) => PAGES[page].some((id) => this.found?.has(id))),
  );

  shows(id: SettingId): boolean {
    return this.found === null || this.found.has(id);
  }

  // Settings of Baby Deer

  change(change: Partial<Settings>): void {
    this.#before = null;
    this.app.changeSettings(change).catch((error: unknown) => {
      this.problem = asProblem(error);
    });
  }

  extract(change: Partial<Settings["extract"]>): void {
    this.change({ extract: { ...this.settings.extract, ...change } });
  }

  create(change: Partial<Settings["create"]>): void {
    this.change({ create: { ...this.settings.create, ...change } });
  }

  removeExtractPreset(name: string): void {
    const before = this.#now;
    this.change({ extractPresets: this.settings.extractPresets.filter((p) => p.name !== name) });
    this.#before = before;
  }

  removePreset(name: string): void {
    const before = this.#now;
    const { presets } = this.settings;
    this.change({ presets: presets.filter((preset) => preset.name !== name) });
    this.#before = before;
  }

  // Settings of the system

  get system(): SystemState | null {
    return this.#system;
  }

  /** What the system does, or will do in a moment. */
  readonly wanted: SystemChange | null = $derived.by(() => {
    if (this.#wanted) return this.#wanted;
    if (!this.#system) return null;
    const { associations, menu, commandLine } = this.#system;
    return {
      associations: associations.filter((type) => type.ours).map((type) => type.id),
      menu,
      commandLine: commandLine.installed,
    };
  });

  changeSystem(change: Partial<SystemChange>): void {
    if (!this.wanted) return;
    this.#before = null;
    this.#wanted = { ...this.wanted, ...change };
    void this.#ask();
  }

  /** One change after another. If there are several in the meantime, only the last one counts. */
  async #ask(): Promise<void> {
    if (this.#asking) return;
    this.#asking = true;
    try {
      while (this.#wanted) {
        const wanted = this.#wanted;
        this.#system = await this.app.backend.changeSystem(wanted);
        this.menuFailed =
          wanted.menu.installed &&
          wanted.menu.items.some((item) => item.enabled) &&
          !this.#system.menu.installed;
        this.refused = this.#system.associations.filter(
          (type) => !type.ours && wanted.associations.includes(type.id),
        );
        if (this.#wanted === wanted) this.#wanted = null;
      }
    } catch (error) {
      this.problem = asProblem(error);
      this.#wanted = null;
    }
    this.#asking = false;
  }

  /** The user comes back from the settings of the system. */
  async lookAgain(): Promise<void> {
    if (this.refused.length === 0 || this.#asking) return;
    this.#system = await this.app.backend.systemState();
    const ours = new Set(this.wanted?.associations);
    this.refused = this.refused.filter((type) => !ours.has(type.id));
  }

  // Back to the beginning

  get #now(): Before {
    return { settings: this.settings, system: this.wanted };
  }

  /** The page as it was after the installation. */
  readonly #original: Partial<Settings> & { system?: Partial<SystemChange> } = $derived.by(() => {
    const { settings, app, page } = this;
    const { defaults } = app.startup;
    const recommended = this.#system?.recommended;
    switch (page) {
      case "general": {
        const { language, theme, accent, autoPictures, remember, lowPriority, threads } = defaults;
        return { language, theme, accent, autoPictures, remember, lowPriority, threads };
      }
      case "files":
        return {
          extract: { ...settings.extract, doubleClick: defaults.extract.doubleClick },
          ...(recommended && { system: { associations: recommended.associations } }),
        };
      case "menu":
        return recommended
          ? { system: { menu: recommended.menu }, extractPresets: defaults.extractPresets }
          : {};
      case "extract":
        return {
          extract: { ...defaults.extract, doubleClick: settings.extract.doubleClick },
        };
      case "create":
        return { create: defaults.create };
      case "passwords":
        return { useSavedPasswords: defaults.useSavedPasswords };
      case "terminal":
        return recommended ? { system: { commandLine: recommended.commandLine } } : {};
      case "about":
        return {
          checkUpdates: defaults.checkUpdates,
          autoInstallUpdates: defaults.autoInstallUpdates,
        };
    }
  });

  /** Whether resetting the page would make a difference. */
  readonly changed: boolean = $derived.by(() => {
    const { system, ...settings } = this.#original;
    const now: Record<string, unknown> = { ...this.settings, ...this.wanted };
    return Object.entries({ ...settings, ...system }).some(([key, value]) => {
      const sorted = key === "associations" ? [...(now[key] as string[])].sort() : now[key];
      const original = key === "associations" ? [...(value as string[])].sort() : value;
      return JSON.stringify(sorted) !== JSON.stringify(original);
    });
  });

  reset(): void {
    const before = this.#now;
    const { system, ...settings } = this.#original;
    if (Object.keys(settings).length > 0) this.change(settings);
    if (system) this.changeSystem(system);
    this.#before = before;
  }

  get canUndo(): boolean {
    return this.#before !== null;
  }

  undo(): void {
    const before = this.#before;
    if (!before) return;
    this.change(before.settings);
    if (before.system) this.changeSystem(before.system);
  }

  // Everything as a file

  /** Returns whether it was done; the user may have changed their mind. */
  async export(title: string, name: string): Promise<boolean> {
    const { backend } = this.app;
    const path = await backend.chooseSave({ title, suggested: `${name}.json`, format: null });
    return path !== null && this.attempt(() => backend.exportSettings(path));
  }

  async import(title: string): Promise<boolean> {
    const { app } = this;
    const [path] = await app.backend.chooseFiles({ title, multiple: false, archives: false });
    if (path === undefined) return false;
    return this.attempt(async () => app.adoptSettings(await app.backend.importSettings(path)));
  }

  /** Does something that can go wrong, and shows what did. */
  async attempt(work: () => Promise<void>): Promise<boolean> {
    try {
      await work();
      return true;
    } catch (error) {
      this.problem = asProblem(error);
      return false;
    }
  }
}

export const [getSettings, setSettings] = createContext<SettingsState>();
