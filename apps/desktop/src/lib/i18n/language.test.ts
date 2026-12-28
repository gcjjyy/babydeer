import { describe, expect, test } from "vitest";
import { bestLanguage, direction } from "./language";

describe("bestLanguage", () => {
  const available = ["de", "en", "ko", "pt-BR", "zh-CN", "zh-TW"];

  test.each([
    [["ko-KR", "en-US"], "ko"],
    [["fr-FR", "de-AT", "en-US"], "de"],
    [["en_GB"], "en"],
    // Another region is better than another language.
    [["pt-PT"], "pt-BR"],
    // The script decides, not the region.
    [["zh-HK"], "zh-TW"],
    [["zh-Hans-SG"], "zh-CN"],
    [["C", "tlh"], "en"],
    [[], "en"],
  ])("%j", (preferred, language) => expect(bestLanguage(preferred, available)).toBe(language));

  test("never offers a script somebody may not read", () => {
    expect(bestLanguage(["zh-TW"], ["en", "zh-CN"])).toBe("en");
  });
});

test("direction", () => {
  expect(direction("ar")).toBe("rtl");
  expect(direction("fa-IR")).toBe("rtl");
  expect(direction("ko")).toBe("ltr");
});
