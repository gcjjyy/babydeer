import { beforeEach, afterEach, describe, expect, test, vi } from "vitest";
import { consonantsOf, lettersOf, matches, Typeahead } from "./typeahead";

describe("Hangul", () => {
  test("is taken apart into the letters one types", () => {
    expect(lettersOf("제주.zip")).toBe("ㅈㅔㅈㅜ.zip");
    expect(lettersOf("원본 읽기")).toBe("ㅇㅜㅓㄴㅂㅗㄴ ㅇㅣㄹㄱㄱㅣ");
    expect(consonantsOf("아기사슴 2호")).toBe("ㅇㄱㅅㅅ 2ㅎ");
  });

  test("written by a Mac, one character per letter, is the same", () => {
    expect(lettersOf("한라산".normalize("NFD"))).toBe(lettersOf("한라산"));
  });
});

describe("matches", () => {
  test("compares beginnings without regard to case", () => {
    expect(matches("Cargo.toml", "car")).toBe(true);
    expect(matches("Cargo.toml", "toml")).toBe(false);
  });

  test("accepts Korean letters and initial consonants", () => {
    expect(matches("제주도 사진", "ㅈㅔㅈㅜ")).toBe(true);
    expect(matches("제주도 사진", "ㅈㅈㄷ")).toBe(true);
    expect(matches("제주도 사진", "ㄷ")).toBe(false);
  });
});

describe("Typeahead", () => {
  beforeEach(() => void vi.useFakeTimers({ toFake: ["performance"] }));
  afterEach(() => void vi.useRealTimers());

  test("collects letters until there is a pause", () => {
    const typeahead = new Typeahead();
    expect(typeahead.type("c")).toEqual({ typed: "c", skipCurrent: true });
    expect(typeahead.type("a")).toEqual({ typed: "ca", skipCurrent: false });
    vi.advanceTimersByTime(1000);
    expect(typeahead.type("r")).toEqual({ typed: "r", skipCurrent: true });
  });

  test("goes through all names with the same first letter", () => {
    const typeahead = new Typeahead();
    typeahead.type("i");
    expect(typeahead.type("i")).toEqual({ typed: "i", skipCurrent: true });
  });
});
