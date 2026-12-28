import { describe, expect, test } from "vitest";
import { FORMATS, SETTINGS } from "$lib/api/mock/system";
import { previewName, validTemplate } from "./nameTemplate";
import {
  allPresets,
  areSame,
  effortOf,
  fitTo,
  optionsOf,
  parsePatterns,
  parseSize,
  SPLITS,
  whyNotFile,
} from "./options";

const format = (id: string) => FORMATS.find((f) => f.id === id)!;
const usual = optionsOf(SETTINGS.create);
const MB = 1024 ** 2;

test("only one name is inserted and the source name is never interpreted", () => {
  const date = new Date(2026, 0, 2, 3, 4, 5);
  const pattern = "%Y%m%d-{name}-%H%M%S-%%";
  expect(validTemplate(pattern)).toBe(true);
  expect(previewName(pattern, "%Y{name}", date)).toBe("20260102-%Y{name}-030405-%");
  for (const text of ["../{name}", "X:\\{name}", "{name}{name}", "%Y", "{name}%n", "{name}%"]) {
    expect(validTemplate(text), text).toBe(false);
  }
  expect(usual).not.toHaveProperty("nameTemplate");
  expect(usual).not.toHaveProperty("dateSuffix");
});

describe("a format takes only what it has", () => {
  const everything = {
    ...usual,
    level: 9,
    method: "ppmd",
    cipher: "lea256",
    encryptNames: true,
    solid: true,
    volumeSize: SPLITS.mail,
    extra: { dictionary: "64m", "code-page": "cp949" },
  };

  test("7z", () => {
    const { method, cipher, encryptNames, solid, volumeSize, extra } = fitTo(
      format("7z"),
      everything,
    );
    expect({ method, cipher, encryptNames, solid, volumeSize, extra }).toEqual({
      method: "ppmd",
      cipher: null,
      encryptNames: true,
      solid: true,
      volumeSize: SPLITS.mail,
      extra: { dictionary: "64m" },
    });
  });

  test("TAR, which does not even compress", () => {
    const fitted = fitTo(format("tar"), everything);
    expect(fitted).toMatchObject({ level: 0, method: null, solid: null });
    expect(fitted.extra).toEqual({});
  });

  test("nothing is compressed with a method if nothing is to be compressed", () => {
    expect(fitTo(format("7z"), { ...everything, level: 0 }).method).toBeNull();
  });
});

describe("presets", () => {
  const named = (id: string) => allPresets(usual, []).find((preset) => preset.id === id)!;

  test("keep what the user always wants", () => {
    const tested = allPresets({ ...usual, test: true }, []);
    expect(tested.map((preset) => preset.options.test)).toEqual([true, true, true, true]);
  });

  test("are recognised however they were chosen", () => {
    const { options } = named("email");
    const chosen = { ...usual, format: "zip", volumeSize: 25 * MB, extra: { dictionary: "1m" } };
    expect(areSame(fitTo(format("zip"), chosen), fitTo(format("zip"), options))).toBe(true);
    expect(areSame(options, named("fast").options)).toBe(false);
  });
});

test("levels between the four words belong to the nearest one", () => {
  expect([0, 1, 3, 5, 6, 7, 9].map(effortOf)).toEqual([
    "store",
    "fast",
    "fast",
    "normal",
    "normal",
    "smallest",
    "smallest",
  ]);
});

test("sizes are understood the way people write them", () => {
  expect(parseSize("200")).toBe(200 * MB);
  expect(parseSize(" 1.5 GB")).toBe(1536 * MB);
  expect(parseSize("1,5g")).toBe(1536 * MB);
  expect(parseSize("650 MiB")).toBe(650 * MB);
  expect(parseSize("200 Mo")).toBe(200 * MB);
  expect(parseSize("1,5 ГБ")).toBe(1536 * MB);
  for (const text of ["", "big", "-3 MB", "10 KB", "1e9 TB", "3 MB each"]) {
    expect(parseSize(text), text).toBeNull();
  }
});

test("patterns are separated by commas, but not by spaces", () => {
  expect(parsePatterns("*.tmp, old files;build,, *.tmp\nThumbs.db")).toEqual([
    "*.tmp",
    "old files",
    "build",
    "Thumbs.db",
  ]);
});

test("names are only refused where the system refuses them", () => {
  expect(whyNotFile("  ", "linux")).toBe("empty");
  expect(whyNotFile("a/b", "macos")).toBe("characters");
  expect(whyNotFile("why?", "linux")).toBeNull();
  expect(whyNotFile("why?", "windows")).toBe("characters");
  expect(whyNotFile("aux", "windows")).toBe("reserved");
  expect(whyNotFile("..", "linux")).toBe("reserved");
});
