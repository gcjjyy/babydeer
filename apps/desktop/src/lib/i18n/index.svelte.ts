/**
 * Texts of the interface.
 *
 *     t("archive.extractAll")
 *     t("archive.extractFiles", { count: 3 })
 *
 * Components that call `t` are updated when the language changes.
 */
import { direction, ISOLATE, END_OF_ISOLATE } from "./language";
import { loadMessages, type Key, type Message, type Messages } from "./messages";

export type { Key } from "./messages";
export type Params = Record<string, string | number>;

interface Language {
  code: string;
  messages: Messages;
  plurals: Intl.PluralRules;
  numbers: Intl.NumberFormat;
  rightToLeft: boolean;
}

let current = $state.raw(describe("en", {}));

function describe(code: string, messages: Messages): Language {
  return {
    code,
    messages,
    plurals: new Intl.PluralRules(code),
    numbers: new Intl.NumberFormat(code),
    rightToLeft: direction(code) === "rtl",
  };
}

/** Code of the language in use, e.g. "ko". */
export function language(): string {
  return current.code;
}

/** Loads a language and switches to it. Missing texts appear in English. */
export async function setLanguage(code: string): Promise<void> {
  const [english, own] = await Promise.all([loadMessages("en"), loadMessages(code)]);
  current = describe(code, { ...english, ...own });
}

export function t(key: Key, params: Params = {}): string {
  const message = current.messages[key];
  return message === undefined ? key : fill(choose(message, params.count), params);
}

function choose(message: Message, count: string | number | undefined): string {
  if (typeof message === "string") return message;
  const category = typeof count === "number" ? current.plurals.select(count) : "other";
  return message[category] ?? message.other ?? "";
}

function fill(text: string, params: Params): string {
  return text.replace(/\{(\w+)\}/g, (placeholder, name: string) => {
    const value = params[name];
    if (value === undefined) return placeholder;
    return typeof value === "number" ? current.numbers.format(value) : isolate(value);
  });
}

/**
 * Keeps something together that may run in the other direction than the text
 * around it, such as a Latin file name in an Arabic sentence.
 */
export function isolate(text: string): string {
  return current.rightToLeft ? ISOLATE + text + END_OF_ISOLATE : text;
}
