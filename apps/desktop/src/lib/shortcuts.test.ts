import { afterEach, describe, expect, test } from "vitest";
import { isAction, keysOf, setPlatform } from "./shortcuts";

const press = (key: string, more: Partial<KeyboardEvent> = {}) =>
  ({
    key,
    code: "",
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    ...more,
  }) as KeyboardEvent;

afterEach(() => setPlatform("linux"));

describe("isAction", () => {
  test("needs exactly the keys of the shortcut", () => {
    expect(isAction(press("f", { ctrlKey: true }), "search")).toBe(true);
    expect(isAction(press("F", { ctrlKey: true }), "search")).toBe(true);
    expect(isAction(press("f"), "search")).toBe(false);
    expect(isAction(press("f", { ctrlKey: true, altKey: true }), "search")).toBe(false);
    expect(isAction(press("N", { ctrlKey: true, shiftKey: true }), "create")).toBe(false);
    expect(isAction(press("N", { ctrlKey: true, shiftKey: true }), "newWindow")).toBe(true);
  });

  test("any of several shortcuts will do", () => {
    expect(isAction(press("Backspace"), "parent")).toBe(true);
    expect(isAction(press("ArrowUp", { altKey: true }), "parent")).toBe(true);
  });

  test("works while typing Hangul", () => {
    expect(isAction(press("ㄹ", { ctrlKey: true, code: "KeyF" }), "search")).toBe(true);
    expect(isAction(press("ㄹ", { ctrlKey: true, code: "KeyG" }), "search")).toBe(false);
  });

  test("uses the command key on macOS", () => {
    setPlatform("macos");
    expect(isAction(press("f", { metaKey: true }), "search")).toBe(true);
    expect(isAction(press("f", { ctrlKey: true }), "search")).toBe(false);
    expect(isAction(press("Backspace", { metaKey: true }), "remove")).toBe(true);
  });
});

test("keysOf writes shortcuts like the system does", () => {
  expect(keysOf("newWindow")).toBe("Ctrl+Shift+N");
  expect(keysOf("settings")).toBe("Ctrl+,");
  expect(keysOf("remove")).toBe("Delete");
  setPlatform("macos");
  expect(keysOf("newWindow")).toBe("⇧⌘N");
  expect(keysOf("remove")).toBe("⌘⌫");
});
