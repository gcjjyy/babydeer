import { beforeEach, describe, expect, test } from "vitest";
import { setLanguage } from "$lib/i18n/index.svelte";
import { languages, loadMessages } from "$lib/i18n/messages";
import { findSettings, PAGES } from "./pages";

const find = (query: string) => [...findSettings(query)];

test("every setting has a name in every language", async () => {
  for (const language of languages) {
    const messages = await loadMessages(language);
    for (const id of Object.values(PAGES).flat()) {
      expect(messages[`settings.${id}`], `${language}: ${id}`).toBeTruthy();
    }
  }
});

describe("search", () => {
  beforeEach(() => setLanguage("en"));

  test("knows words that are not on the screen", () => {
    expect(find("claude")).toEqual(["assistants"]);
    expect(find("overwrite")).toEqual(["conflicts"]);
    expect(find("symlink")).toEqual(["followLinks"]);
  });

  test("needs all words, but in any order and case", () => {
    expect(find("Trash ORIGINALS")).toEqual(["trashSource"]);
    expect(find("compressing junk")).toEqual(["createJunk"]);
  });

  test("works in the language of the user", async () => {
    await setLanguage("ko");
    expect(find("덮어쓰기")).toEqual(["conflicts"]);
    expect(find("깨짐")).toEqual(["encoding"]);
  });
});
