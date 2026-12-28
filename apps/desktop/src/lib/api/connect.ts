/**
 * Connects the interface to its backend: in the application to the real one, in a
 * normal browser to a made-up computer.
 */
import type { App } from "../app.svelte";
import type { Backend } from "./types";

export interface Connection {
  backend: Backend;
  /** Called when the first view is there. */
  ready?: (app: App) => void;
}

export async function connect(): Promise<Connection> {
  // The first condition is known when the pages of the application are built, so that the
  // made-up computer is left out of them.
  if (import.meta.env.MODE === "app" || "__TAURI_INTERNALS__" in window) {
    const { TauriBackend } = await import("./tauri");
    const backend = new TauriBackend();
    return { backend, ready: () => void backend.ready() };
  }
  const { MockBackend, play } = await import("./mock");
  const parameters = new URLSearchParams(location.search);
  const backend = new MockBackend(parameters);
  // Tests use it to do what happens outside of the window.
  Object.assign(window, { mock: backend });
  return { backend, ready: (app) => void play(backend, app, parameters) };
}
