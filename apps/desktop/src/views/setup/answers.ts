/** The answers to a question of the setup, in words. */
import { t, type Key } from "$lib/i18n/index.svelte";
import { nameOfLanguage } from "$lib/i18n/language";
import { languages } from "$lib/i18n/messages";
import type { Question, SetupState } from "./state.svelte";

export interface Answer {
  value: string;
  label: string;
  note?: string;
}

function answer(value: string, label: Key, note?: Key): Answer {
  return { value, label: t(label), ...(note && { note: t(note) }) };
}

export function answersTo(question: Question, { app, detectedLanguage }: SetupState): Answer[] {
  switch (question) {
    case "language": {
      const others = languages.filter((code) => code !== detectedLanguage);
      return [
        {
          value: detectedLanguage,
          label: nameOfLanguage(detectedLanguage),
          note: t("setup.languageDetected"),
        },
        ...others
          .map((code) => ({ value: code, label: nameOfLanguage(code) }))
          .sort((a, b) => a.label.localeCompare(b.label)),
      ];
    }
    case "files":
      return [
        answer("common", "setup.filesCommon", "setup.filesCommonHint"),
        answer("all", "setup.filesAll", "setup.filesAllHint"),
        answer("choose", "setup.filesChoose"),
        answer("none", "setup.filesNone", "setup.filesNoneHint"),
      ];
    case "click":
      return [
        answer("open", "setup.clickOpen", "setup.clickOpenHint"),
        answer("extract", "setup.clickExtract", "setup.clickExtractHint"),
      ];
    case "menu": {
      const hint = app.startup.platform === "macos" ? "setup.finderMenu" : "setup.menuYesHint";
      return [answer("yes", "setup.menuYes", hint), answer("no", "setup.menuNo")];
    }
    case "format": {
      const usual = [
        answer("zip", "setup.formatZip", "setup.formatZipHint"),
        answer("7z", "setup.format7z", "setup.format7zHint"),
        answer("egg", "setup.formatEgg", "setup.formatEggHint"),
      ];
      // Whoever repeats the setup may have settled for something else.
      const current = app.format(app.settings.create.format);
      const known = !current || usual.some(({ value }) => value === current.id);
      return known ? usual : [{ value: current.id, label: current.name }, ...usual];
    }
    case "terminal":
      return [
        answer("yes", "setup.terminalYes", "setup.terminalYesHint"),
        answer("no", "setup.terminalNo"),
      ];
  }
}

/** The chosen answer in a few words, for the summary. */
export function chosenAnswer(question: Question, setup: SetupState): string {
  const value = setup.answers[question];
  if (value === "choose") return t("setup.types", { count: setup.types.length });
  return answersTo(question, setup).find((answer) => answer.value === value)?.label ?? value;
}
