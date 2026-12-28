import { describe, expect, test } from "vitest";
import { rankNames, sortIndices } from "./sort";

/** A small generator, so that a failure can be repeated. */
function random(seed: number): () => number {
  let state = seed;
  return () => (state = (state * 48271) % 2147483647) / 2147483647;
}

async function sorted(names: string[], language: string): Promise<string[]> {
  const ranks = await rankNames(names, language);
  const result: string[] = [];
  names.forEach((name, i) => (result[ranks[i]!] = name));
  return result;
}

test("numbers in names sort by value", async () => {
  const names = ["IMG_10.jpg", "IMG_9.jpg", "img_1.jpg", "IMG_100.jpg", "a 2", "a 02b", "a 1"];
  expect(await sorted(names, "en")).toEqual([
    "a 1",
    "a 2",
    "a 02b",
    "img_1.jpg",
    "IMG_9.jpg",
    "IMG_10.jpg",
    "IMG_100.jpg",
  ]);
});

describe("the shortcut for many names agrees with the exact comparison", () => {
  const next = random(5);
  const alphabet = [..."abcXYZ019 _-.,()[]+&'#~가나다힣글집"];
  const names = Array.from({ length: 6000 }, () =>
    Array.from({ length: 1 + Math.floor(next() * 9) }, () => {
      return alphabet[Math.floor(next() * alphabet.length)]!;
    }).join(""),
  );

  test.each(["en", "ko", "de"])("%s", async (language) => {
    const collator = new Intl.Collator(language, { numeric: true });
    const result = await sorted(names, language);
    const wrong = result.findIndex(
      (name, i) => i > 0 && collator.compare(result[i - 1]!, name) > 0,
    );
    expect(result.slice(Math.max(0, wrong - 1), wrong + 1)).toEqual([]);
  });

  test("names in other scripts use the exact comparison", async () => {
    const collator = new Intl.Collator("ja", { numeric: true });
    const mixed = [...names, "写真 2.jpg", "写真 10.jpg", "ñandú", "Ärger"];
    const result = await sorted(mixed, "ja");
    expect(result).toEqual(mixed.toSorted(collator.compare));
  });
});

describe("sorting in slices", () => {
  test("is a stable sort for any length", async () => {
    const next = random(11);
    for (const length of [0, 1, 511, 512, 513, 5000]) {
      const values = Array.from({ length }, () => Math.floor(next() * 50));
      const order = await sortIndices(length, (a, b) => values[a]! - values[b]!);
      const expected = values.map((_, i) => i).sort((a, b) => values[a]! - values[b]! || a - b);
      expect([...order]).toEqual(expected);
    }
  });

  test("stops when it is no longer needed", async () => {
    const abort = new AbortController();
    const slow = (a: number, b: number) => {
      for (const end = performance.now() + 0.01; performance.now() < end;);
      return b - a;
    };
    const work = sortIndices(20_000, slow, abort.signal);
    abort.abort();
    await expect(work).rejects.toThrow("abort");
  });
});
