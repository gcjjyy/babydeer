/** Six questions, a summary, and what became of the answers. */
import { asProblem } from "$lib/api/problem";
import type { Association, Problem, SystemChange, SystemState } from "$lib/api/types";
import type { App } from "$lib/app.svelte";
import { HOUSE_PARTS, type HousePart } from "$lib/components/House.svelte";
import { language, setLanguage } from "$lib/i18n/index.svelte";
import { bestLanguage } from "$lib/i18n/language";
import { languages } from "$lib/i18n/messages";

export const QUESTIONS = ["language", "files", "click", "menu", "format", "terminal"] as const;
export type Question = (typeof QUESTIONS)[number];
export type Step = Question | "summary" | "result";

/** What came of an answer that changes something in the system. */
export interface Outcome {
  id: "files" | "menu" | "terminal";
  done: boolean;
}

export class SetupState {
  step: Step = $state("language");
  /** Which way the user is going, for the animation. */
  forward = $state(true);
  answers: Record<Question, string> = $state({
    language: language(),
    files: "common",
    click: "open",
    menu: "yes",
    format: "zip",
    terminal: "no",
  });
  /** File types for the answer "Let me choose". */
  chosen: string[] = $state.raw([]);
  system: SystemState | null = $state.raw(null);
  /** All of them, except for what is not possible here. */
  readonly questions: readonly Question[] = $derived(
    this.system?.noMenu ? QUESTIONS.filter((question) => question !== "menu") : QUESTIONS,
  );
  /** The answers are being put into effect. */
  working = $state(false);
  problem: Problem | null = $state.raw(null);

  /** The question was opened from the summary, which comes next again. */
  #revising = $state(false);
  /** What the user has said already. The system can take a while to tell how it is. */
  #answered = new Set<Question>();
  #loading: Promise<void>;

  constructor(readonly app: App) {
    const { extract, create } = app.settings;
    this.answers.click = extract.doubleClick;
    this.answers.format = create.format;
    this.#loading = this.#load();
    // `apply` asks once more; until then nobody misses the answer.
    this.#loading.catch(() => {});
  }

  async #load(): Promise<void> {
    const system = await this.app.backend.systemState();
    const { associations, menu, commandLine, recommended } = system;
    // Whoever repeats the setup finds everything as it is, not as it would be suggested.
    const again = this.app.settings.setupDone;
    const ids = again
      ? associations.filter((a) => a.ours).map((a) => a.id)
      : recommended.associations;
    const yes = (value: boolean) => (value ? "yes" : "no");
    this.chosen = ids;
    this.#suggest("files", nameOfChoice(ids, associations));
    this.#suggest("menu", yes((again ? menu : recommended.menu).installed));
    this.#suggest("terminal", yes(again ? commandLine.installed : recommended.commandLine));
    this.system = system;
    if (system.noMenu) {
      this.answers.menu = "no";
      if (this.step === "menu") this.step = "format";
    }
  }

  #suggest(question: Question, value: string): void {
    if (!this.#answered.has(question)) this.answers[question] = value;
  }

  get detectedLanguage(): string {
    return bestLanguage(this.app.startup.locales, languages);
  }

  /** Position of the current question, or the number of questions after the last one. */
  get position(): number {
    const position = this.questions.indexOf(this.step as Question);
    return position < 0 ? this.questions.length : position;
  }

  get canGoBack(): boolean {
    return this.#revising || (this.position > 0 && this.step !== "result");
  }

  /** Every answer adds a part to the house. */
  get parts(): readonly HousePart[] {
    const place = QUESTIONS.indexOf(this.step as Question);
    return this.#revising || place < 0 ? HOUSE_PARTS : HOUSE_PARTS.slice(0, place);
  }

  /** All of it is done, somebody is at home. */
  get finished(): boolean {
    return this.step === "result" && !this.working && !this.problem;
  }

  /** Ids of the file types the answer stands for. */
  readonly types: readonly string[] = $derived.by(() => {
    const associations = this.system?.associations ?? [];
    switch (this.answers.files) {
      case "common":
        return associations.filter((a) => a.group === "essential").map((a) => a.id);
      case "all":
        return associations.map((a) => a.id);
      case "choose":
        return this.chosen;
      default:
        return [];
    }
  });

  answer(question: Question, value: string): void {
    this.answers[question] = value;
    this.#answered.add(question);
    // The question itself should be readable already.
    if (question === "language") void setLanguage(value);
  }

  next(): void {
    if (this.step === "summary") return void this.apply();
    if (this.step === "result") return this.working ? undefined : this.leave();
    // Going on with what is suggested is an answer as well.
    this.#answered.add(this.step);
    this.forward = true;
    this.step = this.#revising ? "summary" : (this.questions[this.position + 1] ?? "summary");
    this.#revising = false;
  }

  back(): void {
    this.forward = false;
    if (this.#revising) this.step = "summary";
    else this.step = this.questions[Math.max(0, this.position - 1)]!;
    this.#revising = false;
  }

  /** Changes a single answer and comes back to the summary. */
  revise(question: Question): void {
    this.forward = false;
    this.#revising = true;
    this.step = question;
  }

  /** What is to be changed in the system. */
  get #change(): SystemChange {
    const { menu, recommended } = this.system!;
    const known = menu.installed ? menu : recommended.menu;
    return {
      associations: [...this.types],
      menu: { ...known, installed: this.answers.menu === "yes" },
      commandLine: this.answers.terminal === "yes",
    };
  }

  async apply(): Promise<void> {
    if (this.working) return;
    this.forward = true;
    this.step = "result";
    this.working = true;
    this.problem = null;
    const { app, answers } = this;
    const { extract, create } = app.settings;
    const sameFormat = answers.format === create.format;
    const format = { format: answers.format, method: null, cipher: null, solid: null, extra: {} };
    try {
      if (!this.system) await this.#loading.catch(() => this.#load());
      await app.changeSettings({
        setupDone: true,
        language: answers.language === this.detectedLanguage ? null : answers.language,
        extract: { ...extract, doubleClick: answers.click as typeof extract.doubleClick },
        create: sameFormat ? create : { ...create, ...format },
      });
      this.system = await app.backend.changeSystem(this.#change);
    } catch (error) {
      this.problem = asProblem(error);
    }
    this.working = false;
  }

  /** The system does not have to do what it is asked. */
  readonly outcomes: Outcome[] = $derived.by(() => {
    const { system, answers } = this;
    if (!system || this.step !== "result") return [];
    const outcomes: (Outcome | false)[] = [
      this.count > 0 && { id: "files", done: true },
      answers.menu === "yes" && { id: "menu", done: system.menu.installed },
      answers.terminal === "yes" && { id: "terminal", done: system.commandLine.installed },
    ];
    return outcomes.filter((outcome) => outcome !== false);
  });

  /** How many file types open with Baby Deer now. */
  get count(): number {
    return this.system?.associations.filter((a) => a.ours).length ?? 0;
  }

  /** File types the system wants to be told about by the user. */
  readonly refused: Association[] = $derived.by(() =>
    (this.system?.associations ?? []).filter((a) => !a.ours && this.types.includes(a.id)),
  );

  /** The user comes back from the settings of the system. */
  async lookAgain(): Promise<void> {
    if (this.step !== "result" || this.working || this.refused.length === 0) return;
    this.system = await this.app.backend.systemState();
  }

  /** Everything stays as it is, also the language, which may have been tried out. */
  async skip(): Promise<void> {
    const { app } = this;
    if (app.settings.setupDone) await app.applyLanguage();
    else {
      const { language } = app.settings;
      // If this cannot be saved, the questions come again next time; that is no reason to stay.
      await app.changeSettings({ setupDone: true, language }).catch(() => {});
    }
    this.leave();
  }

  leave(): void {
    if (this.app.canGoBack) this.app.back();
    else this.app.home();
  }
}

/** Finds the answer that stands for these file types. */
function nameOfChoice(ids: readonly string[], associations: readonly Association[]): string {
  if (ids.length === 0) return "none";
  if (ids.length === associations.length) return "all";
  const common = associations.filter((a) => a.group === "essential");
  const same = common.length === ids.length && common.every((a) => ids.includes(a.id));
  return same ? "common" : "choose";
}
