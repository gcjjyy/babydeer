import { expect, test } from "vitest";

/**
 * Windows and macOS take "menu.svelte" for "Menu.svelte". The first is also how a module
 * called "menu.svelte.ts" is imported, which must not find the component instead.
 */
test("no two files have the same name where capitals do not count", () => {
  const files = Object.keys(import.meta.glob("./**/*.{svelte,ts}"));
  expect(files.length).toBeGreaterThan(100);
  const names = files.map((file) => file.toLowerCase().replace(/\.ts$/, ""));
  expect(files.filter((_, i) => names.indexOf(names[i]!) !== i)).toEqual([]);
});
