import { beforeEach, describe, expect, test } from "vitest";
import { language, setLanguage, t } from "./index.svelte";
import { languages, loadMessages, type Message } from "./messages";

describe("t", () => {
  beforeEach(() => setLanguage("en"));

  test("chooses the plural form and writes numbers like the language does", () => {
    expect(t("common.files", { count: 1 })).toBe("1 file");
    expect(t("common.files", { count: 0 })).toBe("0 files");
    expect(t("common.files", { count: 200_000 })).toBe("200,000 files");
  });

  test("changes with the language", async () => {
    await setLanguage("ko");
    expect(language()).toBe("ko");
    expect(t("common.files", { count: 1 })).toBe("파일 1개");
  });

  test("shows English where a translation is missing", async () => {
    await setLanguage("tlh");
    expect(t("common.cancel")).toBe("Cancel");
  });

  test("names stay together in languages written from right to left", async () => {
    await setLanguage("ar");
    expect(t("archive.deleteFile", { name: "a (1).txt" })).toContain("\u2068a (1).txt\u2069");
  });
});

describe.each(languages)("the translation %s", (code) => {
  const texts = (message: Message) =>
    typeof message === "string" ? [message] : Object.values(message);
  const placeholders = (message: Message) =>
    texts(message).flatMap((text) => text.match(/\{\w+\}/g) ?? []);

  test("has the same texts as the English one", async () => {
    const own = Object.keys(await loadMessages(code)).sort();
    expect(own).toEqual(Object.keys(await loadMessages("en")).sort());
  });

  test("uses only placeholders the English one has", async () => {
    const english = await loadMessages("en");
    for (const [key, message] of Object.entries(await loadMessages(code))) {
      const known = placeholders(english[key]!);
      const unknown = placeholders(message).filter((name) => !known.includes(name));
      expect({ key, unknown }).toEqual({ key, unknown: [] });
    }
  });

  test("has the plural forms of the language", async () => {
    const rules = new Intl.PluralRules(code);
    const needed = new Set(Array.from({ length: 200 }, (_, count) => rules.select(count)));
    const possible: string[] = rules.resolvedOptions().pluralCategories;
    for (const [key, message] of Object.entries(await loadMessages(code))) {
      if (typeof message === "string") continue;
      const missing = [...needed].filter((form) => !(form in message));
      const useless = Object.keys(message).filter((form) => !possible.includes(form));
      expect({ key, missing, useless }).toEqual({ key, missing: [], useless: [] });
    }
  });
});
