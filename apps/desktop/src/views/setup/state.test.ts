import { describe, expect, test } from "vitest";
import type { Settings, Startup, SystemChange, SystemState } from "$lib/api/types";
import type { Backend } from "$lib/api/types";
import { App } from "$lib/app.svelte";
import { SetupState } from "./state.svelte";

const TYPES = ["zip", "egg", "arj"].map((id) => ({
  id,
  group: id === "arj" ? "rare" : "essential",
  ours: false,
}));

const SYSTEM = {
  associations: TYPES,
  menu: { installed: false, items: [] },
  commandLine: { installed: false },
  recommended: {
    associations: ["zip", "egg"],
    menu: { installed: true, items: [] },
    commandLine: true,
  },
} as unknown as SystemState;

/** An application whose backend tells how the system is when `tell` is called. */
function setUp(setupDone = false) {
  const settings = {
    language: null,
    setupDone,
    extract: { doubleClick: "open" },
    create: { format: "zip" },
  } as unknown as Settings;
  const saved: Settings[] = [];
  const asked: SystemChange[] = [];
  const answers: PromiseWithResolvers<SystemState>[] = [];
  const backend = {
    systemState: () => {
      const answer = Promise.withResolvers<SystemState>();
      answers.push(answer);
      return answer.promise;
    },
    changeSystem: async (change: SystemChange) => {
      asked.push(change);
      return SYSTEM;
    },
    saveSettings: async (settings: Settings) => void saved.push(settings),
  } as unknown as Backend;
  const startup = { settings, locales: ["en"], platform: "linux", places: {} } as unknown;
  const setup = new SetupState(new App(backend, startup as Startup));
  return { setup, saved, asked, answers };
}

describe("SetupState", () => {
  test("suggests what fits the system", async () => {
    const { setup, answers } = setUp();
    answers[0]!.resolve(SYSTEM);
    await expect.poll(() => setup.system).not.toBeNull();
    expect(setup.answers).toMatchObject({ files: "common", menu: "yes", terminal: "yes" });
  });

  test("keeps what the user has said before the system answers", async () => {
    const { setup, answers } = setUp(true);
    setup.next();
    setup.answer("files", "all");
    setup.next();
    setup.next();
    // The question about the menu was gone through without a change.
    setup.next();
    answers[0]!.resolve(SYSTEM);
    await expect.poll(() => setup.system).not.toBeNull();
    expect(setup.answers).toMatchObject({ files: "all", menu: "yes", terminal: "no" });
  });

  test("does not ask for a menu where there can be none", async () => {
    const { setup, answers } = setUp();
    for (let i = 0; i < 3; i += 1) setup.next();
    expect(setup.step).toBe("menu");
    setup.answer("menu", "yes");
    answers[0]!.resolve({ ...SYSTEM, noMenu: true });
    await expect.poll(() => setup.system).not.toBeNull();
    expect(setup.step).toBe("format");
    expect([setup.position, setup.questions.length]).toEqual([3, 5]);
    expect(setup.parts).toHaveLength(4);
    setup.back();
    expect(setup.step).toBe("click");
    for (let i = 0; i < 3; i += 1) setup.next();
    expect(setup.step).toBe("summary");
    expect(setup.parts).toHaveLength(6);
    setup.back();
    expect(setup.step).toBe("terminal");
    expect(setup.answers.menu).toBe("no");
  });

  test("waits for the system in the end, and asks again if that failed", async () => {
    const { setup, saved, asked, answers } = setUp();
    setup.answer("terminal", "no");
    const applied = setup.apply();
    expect(setup.step).toBe("result");
    answers[0]!.reject(new Error("busy"));
    await expect.poll(() => answers.length).toBe(2);
    expect(asked).toEqual([]);
    answers[1]!.resolve(SYSTEM);
    await applied;
    expect(setup.problem).toBeNull();
    expect(saved.at(-1)).toMatchObject({ setupDone: true });
    expect(asked).toEqual([
      { associations: ["zip", "egg"], menu: { installed: true, items: [] }, commandLine: false },
    ]);
  });
});
