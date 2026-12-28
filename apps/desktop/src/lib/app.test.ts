import { expect, test } from "vitest";
import type { Backend, Settings, Startup } from "./api/types";
import { App } from "./app.svelte";

test("saves the settings one after another, the latest ones last", async () => {
  const settings = { theme: "system", remember: true } as Settings;
  const written: Settings["theme"][] = [];
  const disk = Promise.withResolvers<void>();
  const backend = {
    saveSettings: async (settings: Settings) => {
      // The first one takes longest.
      if (written.length === 0) await disk.promise;
      written.push(settings.theme);
    },
  } as unknown as Backend;
  const startup = { settings, locales: ["en"], platform: "linux", places: {} } as unknown;
  const app = new App(backend, startup as Startup);
  const saved = [app.changeSettings({ theme: "dark" }), app.changeSettings({ theme: "light" })];
  expect(app.settings.theme).toBe("light");
  disk.resolve();
  await Promise.all(saved);
  expect(written.at(-1)).toBe("light");
});
