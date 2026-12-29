import { expect, test } from "vitest";
import type { Backend, JobResult, Settings, Startup } from "./api/types";
import type { ArchiveState } from "../views/archive/state.svelte";
import { App } from "./app.svelte";

test("a dropped first volume opens as an archive even without a format of its own", () => {
  const startup = {
    settings: {},
    platform: "linux",
    places: {},
    formats: [{ extensions: ["7z", "docx", "bin", "cue"] }],
  } as unknown as Startup;
  const app = new App({} as Backend, startup);
  expect(app.isArchive("split.7z.001")).toBe(true);
  expect(app.isArchive("split.001")).toBe(true);
  expect(app.isArchive("split.7z.002")).toBe(false);
  expect(app.isArchive("folder/.001")).toBe(false);
  expect(app.isArchive("letter.docx")).toBe(false);
  expect(app.isArchive("disc.CUE")).toBe(true);
  expect(app.isArchive("disc.BIN")).toBe(true);
});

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

test("only a clean extraction can close the same window, without pending work", async () => {
  const { SETTINGS } = await import("./api/mock/system");
  const settings = { ...SETTINGS, extract: { ...SETTINGS.extract } };
  let closed = 0;
  const backend = { closeWindow: async () => closed++ } as unknown as Backend;
  const startup = { settings, locales: ["en"], platform: "linux", places: {} } as unknown;
  const app = new App(backend, startup as Startup);
  const view = app.view;
  const result = { outcome: "done", fullyExtracted: true } as JobResult;
  app.afterExtraction(view, result);
  expect(closed).toBe(0);
  settings.extract.closeWindow = true;
  app.afterExtraction(view, { ...result, outcome: "cancelled" });
  app.afterExtraction(view, { ...result, fullyExtracted: false });
  app.afterExtraction({ name: "start" }, result);
  expect(closed).toBe(0);
  app.queue.add("test", ["/a.zip"], settings);
  app.afterExtraction(view, result);
  expect(closed).toBe(0);
  app.queue.remove(0);
  const changedEntries = ["notes.md"];
  const archive = { canEdit: true, changedEntries } as unknown as ArchiveState;
  app.show({ name: "archive", archive });
  app.afterExtraction(app.view, result);
  expect(closed).toBe(0);
  changedEntries.pop();
  app.afterExtraction(app.view, result);
  expect(closed).toBe(1);
});

test("declining automatic installation keeps the startup check only", async () => {
  const { SETTINGS } = await import("./api/mock/system");
  const settings = { ...SETTINGS, checkUpdates: true };
  const written: boolean[] = [];
  const backend = {
    saveSettings: async (value: Settings) => {
      written.push(value.autoInstallUpdates);
      if (value.autoInstallUpdates) throw { code: "cancelled", message: "Cancelled" };
    },
  } as unknown as Backend;
  const startup = { settings, locales: ["en"], platform: "linux", places: {} } as unknown;
  const app = new App(backend, startup as Startup);
  await app.changeSettings({ autoInstallUpdates: true });
  expect(written).toEqual([true, false]);
  expect(app.settings).toMatchObject({ checkUpdates: true, autoInstallUpdates: false });
});
