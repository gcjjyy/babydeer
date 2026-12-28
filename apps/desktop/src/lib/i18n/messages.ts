/**
 * The translations in `locales/<language>/<namespace>.json` at the root of the
 * repository, which the command line uses as well.
 *
 * The English files define which keys exist. A new namespace is added here once
 * and is then available in all languages.
 */
import type archive from "../../../../../locales/en/archive.json";
import type common from "../../../../../locales/en/common.json";
import type create from "../../../../../locales/en/create.json";
import type encodings from "../../../../../locales/en/encodings.json";
import type errors from "../../../../../locales/en/errors.json";
import type formats from "../../../../../locales/en/formats.json";
import type hash from "../../../../../locales/en/hash.json";
import type jobs from "../../../../../locales/en/jobs.json";
import type kinds from "../../../../../locales/en/kinds.json";
import type menu from "../../../../../locales/en/menu.json";
import type settings from "../../../../../locales/en/settings.json";
import type setup from "../../../../../locales/en/setup.json";
import type start from "../../../../../locales/en/start.json";
import type task from "../../../../../locales/en/task.json";
import type units from "../../../../../locales/en/units.json";

interface Namespaces {
  archive: typeof archive;
  common: typeof common;
  create: typeof create;
  encodings: typeof encodings;
  errors: typeof errors;
  formats: typeof formats;
  hash: typeof hash;
  jobs: typeof jobs;
  kinds: typeof kinds;
  menu: typeof menu;
  settings: typeof settings;
  setup: typeof setup;
  start: typeof start;
  task: typeof task;
  units: typeof units;
}

/** For example `archive.extractAll`. */
export type Key = {
  [N in keyof Namespaces]: `${N}.${Extract<keyof Namespaces[N], string>}`;
}[keyof Namespaces];

/** Text with `{name}` placeholders, or one text per plural category of `count`. */
export type Message = string | Partial<Record<Intl.LDMLPluralRule, string>>;
export type Messages = Record<string, Message>;

// The texts in sfx.json are for self-extracting programs, which have them built in.
const files = import.meta.glob<Messages>(
  ["../../../../../locales/*/*.json", "!../../../../../locales/*/sfx.json"],
  { import: "default" },
);

/** `../locales/ko/archive.json` → `["ko", "archive"]` */
function parse(file: string): [language: string, namespace: string] {
  const [name = "", language = ""] = file.split("/").reverse();
  return [language, name.replace(".json", "")];
}

/** Languages there are translations for, e.g. `["en", "ko"]`. */
export const languages: readonly string[] = [
  ...new Set(Object.keys(files).map((file) => parse(file)[0])),
].sort();

const loaded = new Map<string, Promise<Messages>>();

/** All texts of a language, with keys like those of `Key`. */
export function loadMessages(language: string): Promise<Messages> {
  let messages = loaded.get(language);
  if (!messages) {
    messages = readAll(language);
    loaded.set(language, messages);
  }
  return messages;
}

async function readAll(language: string): Promise<Messages> {
  const messages: Messages = {};
  await Promise.all(
    Object.entries(files).map(async ([file, read]) => {
      const [owner, namespace] = parse(file);
      if (owner !== language) return;
      for (const [key, message] of Object.entries(await read())) {
        messages[`${namespace}.${key}`] = message;
      }
    }),
  );
  return messages;
}
