import { beforeAll, describe, expect, test } from "vitest";
import { setLanguage } from "../i18n/index.svelte";
import { loadMessages } from "../i18n/messages";
import { advise, asProblem, details, explain, headline } from "./problem";
import type { Problem } from "./types";

beforeAll(() => setLanguage("en"));

const damaged: Problem = {
  code: "checksum_mismatch",
  message: "CRC-32 is 5b1f09c2",
  path: "a/b.jpg",
};

test("asProblem keeps problems and wraps everything else", () => {
  expect(asProblem(damaged)).toBe(damaged);
  expect(asProblem(new TypeError("x is undefined"))).toEqual({
    code: "internal_error",
    message: "TypeError: x is undefined",
    path: null,
  });
  expect(asProblem("lost")).toMatchObject({ code: "internal_error", message: "lost" });
});

describe("words for a problem", () => {
  test("say what happened and what to do", () => {
    expect(explain(damaged)).toBe("The content of the file is damaged.");
    expect(headline(damaged)).toBe("The content of the file is damaged");
    expect(advise(damaged)).toMatch(/^Download the archive again/);
  });

  test("exist for codes nobody has heard of", () => {
    const strange = { ...damaged, code: "quantum_flux" };
    expect(explain(strange)).toBe("Something went wrong inside Baby Deer.");
    expect(advise(strange)).toMatch(/^Copy the details/);
  });

  test("give no advice after a warning that needs none", async () => {
    const renamed = { ...damaged, code: "renamed_unsafe_name" };
    expect(explain(renamed)).toMatch(/^The name/);
    expect(advise(renamed)).toBeNull();
    // Advice without a problem would be a mistyped code.
    const keys = Object.keys(await loadMessages("en")).filter((key) => key.startsWith("errors."));
    const lost = keys.filter((k) => k.endsWith("_hint") && !keys.includes(k.slice(0, -5)));
    expect(lost).toEqual([]);
  });
});

test("details are complete and in English", () => {
  expect(details([damaged, { code: "io_error", message: "os error 5", path: null }])).toBe(
    "a/b.jpg: checksum_mismatch: CRC-32 is 5b1f09c2\nio_error: os error 5",
  );
});
