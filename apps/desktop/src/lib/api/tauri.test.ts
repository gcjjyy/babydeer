/** Both sides of the application have to use the same names. */
import { describe, expect, test } from "vitest";
import capability from "../../../src-tauri/capabilities/windows.json?raw";
import commands from "../../../src-tauri/src/commands.rs?raw";
import host from "../../../src-tauri/src/host.rs?raw";
import main from "../../../src-tauri/src/main.rs?raw";
import windows from "../../../src-tauri/src/windows.rs?raw";
import client from "./tauri.ts?raw";
import contract from "./types.ts?raw";

const { permissions } = JSON.parse(capability) as { permissions: string[] };

const camel = (name: string) => name.replace(/_(\w)/g, (_, letter: string) => letter.toUpperCase());
const all = (text: string, pattern: RegExp) => [...text.matchAll(pattern)].map((m) => m.slice(1));

/** Name → arguments the page has to send. */
const offered = new Map(
  all(commands, /#\[tauri::command\]\npub async fn (\w+)\(([^)]*)\)/g).map(([name, list]) => {
    const parameters = all(list!, /(\w+): (?!WebviewWindow)/g).map(([p]) => camel(p!));
    return [name!, parameters.sort()];
  }),
);
/** What the page asks for, with the arguments it sends. */
const called = new Map(
  all(client, /invoke(?:<[^(]*>)?\("(\w+)"(?:, \{([^}]*)\})?/g).map(([name, list]) => {
    const names = (list ?? "").split(",").map((part) => part.split(":")[0]!.trim());
    return [name!, names.filter(Boolean).sort()];
  }),
);

describe("calls", () => {
  test("have the same names and arguments on both sides", () => {
    expect(offered.size).toBeGreaterThan(40);
    expect(Object.fromEntries(called)).toEqual(Object.fromEntries(offered));
  });

  test("are registered and allowed", () => {
    const names = [...offered.keys()].sort();
    expect(
      all(main, /commands::(\w+),/g)
        .flat()
        .sort(),
    ).toEqual(names);
    const allowed = permissions.filter((name) => name.startsWith("allow-"));
    expect(allowed.map((name) => name.slice(6).replaceAll("-", "_")).sort()).toEqual(names);
  });

  test("are named like in the contract", () => {
    const backend = contract.slice(contract.indexOf("export interface Backend"));
    const methods = all(backend, /^ {2}(\w+)\(/gm).flat();
    // Without a call: these are addresses and events, or consist of several calls.
    const others = ["thumbnail", "dragOut", "onDrop", "onClose", "onIntent", "onEntryChanged"];
    // Calls of a job, the two halves of `dragOut`, and the first sign of life.
    const more = ["answer", "pause", "resume", "cancel", "prepareDrag", "startDrag", "ready"];
    const expected = [...methods.filter((name) => !others.includes(name)), ...more];
    expect([...offered.keys()].map(camel).sort()).toEqual(expected.sort());
  });
});

test("events have the same names on both sides", () => {
  const sent = all(windows + host, /emit\([^;]*?"([\w-]+)"/gs).flat();
  const heard = all(client, /#listen\("([\w-]+)"/g).flat();
  expect([...new Set(sent)].sort()).toEqual(heard.sort());
});
