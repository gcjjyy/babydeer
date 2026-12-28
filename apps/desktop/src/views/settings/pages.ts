/** Which settings there are, on which page, and how they are found by their words. */
import type { Platform } from "$lib/api/types";
import { t, type Key } from "$lib/i18n/index.svelte";

export const PAGES = {
  general: [
    "language",
    "theme",
    "accent",
    "autoPictures",
    "remember",
    "lowPriority",
    "threads",
    "transfer",
    "setup",
  ],
  files: ["doubleClick", "types"],
  menu: ["menu", "menuItems", "menuExtractPresets", "menuPresets"],
  extract: [
    "extractTo",
    "folder",
    "conflicts",
    "openFolder",
    "closeWindow",
    "trashArchive",
    "extractJunk",
    "extractExclude",
    "maxFiles",
    "maxMib",
    "encoding",
  ],
  create: [
    "format",
    "level",
    "method",
    "split",
    "dateSuffix",
    "saveTo",
    "createJunk",
    "createExclude",
    "followLinks",
    "test",
    "trashSource",
    "presets",
  ],
  passwords: ["useSaved", "saved"],
  terminal: ["commandLine", "assistants"],
  about: ["version", "updates", "licences"],
} as const;

export type PageId = keyof typeof PAGES;
export type SettingId = (typeof PAGES)[PageId][number];
export const PAGE_IDS = Object.keys(PAGES) as PageId[];

/** The same words belong to a setting on two pages. */
const SHARED: Partial<Record<SettingId, string>> = {
  extractJunk: "junk",
  createJunk: "junk",
  extractExclude: "exclude",
  createExclude: "exclude",
};

/** Not every setting needs an explanation. */
export function hintOf(id: SettingId, platform?: Platform): string | null {
  if (id === "menu" && platform === "macos") return t("setup.finderMenu");
  return optional(`${id}Hint`) ?? optional(`${SHARED[id]}Hint`);
}

function optional(name: string): string | null {
  const key = `settings.${name}` as Key;
  const text = t(key);
  return text === key ? null : text;
}

/**
 * The settings that have to do with all words of a text. Besides their label and hint
 * they have words somebody else might call them.
 */
export function findSettings(
  query: string,
  platform?: Platform,
  methods?: string[],
): Set<SettingId> {
  const words = normalize(query).split(/\s+/).filter(Boolean);
  const found = PAGE_IDS.flatMap((page) =>
    (PAGES[page] as readonly SettingId[]).filter((id) => {
      const known = [
        t(`settings.${id}`),
        id === "updates" ? t("settings.autoInstallUpdates") : null,
        id === "method" ? methods?.join(" ") : null,
        hintOf(id, platform),
        optional(`${id}Words`) ?? optional(`${SHARED[id]}Words`),
        t(`settings.page_${page}`),
      ];
      const text = normalize(known.filter(Boolean).join(" "));
      return words.every((word) => text.includes(word));
    }),
  );
  return new Set(found);
}

function normalize(text: string): string {
  return text.normalize("NFKC").toLowerCase();
}
