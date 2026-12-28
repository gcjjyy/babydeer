/** The few things we need of WebDriver, spoken with the driver of WebKitGTK. */
import { spawn, spawnSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";

const ELEMENT = "element-6066-11e4-a52e-4f735466cecf";
let port = 4500 + (process.pid % 400);

/** Finds something people would point at: by its role and what it is called. */
const FIND = `
  const [selector, name, exact] = arguments;
  const visible = (e) => e.checkVisibility() && e.getClientRects().length > 0;
  const called = (e) => {
    const label = e.getAttribute("aria-label") ?? e.labels?.[0]?.textContent ?? e.textContent;
    return label.replace(/\\s+/g, " ").trim();
  };
  const all = [...document.querySelectorAll(selector)].filter(visible);
  return all.find((e) => name === null || called(e) === name) ??
    (exact ? null : all.find((e) => called(e).includes(name))) ?? null;`;

export class Window {
  #driver;
  #url;
  #environment;

  constructor(environment) {
    this.#environment = environment;
  }

  /** Starts the application and waits until its page is there. */
  static async start(program, args, environment = {}) {
    const window = new Window(environment);
    await window.#start(program, args);
    return window;
  }

  async #start(program, args) {
    port += 1;
    const env = { ...process.env, ...this.#environment, TAURI_WEBVIEW_AUTOMATION: "true" };
    this.#driver = spawn("WebKitWebDriver", ["--host=127.0.0.1", `--port=${port}`], {
      env,
      stdio: ["ignore", "inherit", "inherit"],
    });
    this.#url = `http://127.0.0.1:${port}`;
    await until("the driver", () =>
      fetch(`${this.#url}/status`).then(
        () => true,
        () => false,
      ),
    );
    const options = { "webkitgtk:browserOptions": { binary: program, args } };
    const { sessionId } = await this.#send("POST", "/session", {
      capabilities: { alwaysMatch: options },
    });
    this.#url += `/session/${sessionId}`;
    // The window is shown later than its page is ready, and nothing in it can be clicked before.
    const script = "return innerWidth > 0 && !!document.querySelector('#app > *')";
    // The driver never answers if the page is replaced by the first one just now.
    const isShown = () => this.#send("POST", "/execute/sync", { script, args: [] }, 2);
    await until("the first view", () => isShown().catch(isTimeout));
  }

  async #send(method, path, body, seconds = 60) {
    const response = await fetch(this.#url + path, {
      method,
      signal: AbortSignal.timeout(seconds * 1000),
      ...(body ? { body: JSON.stringify(body) } : {}),
    });
    const { value } = await response.json();
    if (!response.ok) throw new Error(`${path}: ${value.error}: ${value.message}`);
    return value;
  }

  /** Runs JavaScript in the page. */
  run(script, ...args) {
    return this.#send("POST", "/execute/sync", { script, args });
  }

  async find(selector, name = null, { exact = false, seconds = 20 } = {}) {
    let element = null;
    const what = `${selector} "${name ?? ""}"`;
    await until(what, async () => (element = await this.run(FIND, selector, name, exact)), seconds);
    return element[ELEMENT];
  }

  async click(selector, name, options) {
    const id = await this.find(selector, name, options);
    await this.#send("POST", `/element/${id}/click`, {});
  }

  async type(selector, name, text) {
    const id = await this.find(selector, name);
    await this.#send("POST", `/element/${id}/value`, { text });
  }

  /** Presses keys wherever the focus is. */
  async press(...keys) {
    const actions = keys.map((value) => ({ type: "keyDown", value }));
    const released = keys.toReversed().map((value) => ({ type: "keyUp", value }));
    const pressed = { type: "key", id: "keyboard", actions: [...actions, ...released] };
    await this.#send("POST", "/actions", { actions: [pressed] });
  }

  /** Waits until a text can be read somewhere. */
  read(text, seconds = 30) {
    const script = "return document.body.innerText.includes(arguments[0])";
    return until(`"${text}" to be read`, () => this.run(script, text), seconds);
  }

  title() {
    return this.#send("GET", "/window/handle").then(() => this.run("return document.title"));
  }

  async picture(file) {
    // Until fonts and colours have settled.
    await sleep(400);
    writeFileSync(file, await this.#send("GET", "/screenshot"), "base64");
  }

  async close() {
    const { stdout } = spawnSync("pgrep", ["-P", `${this.#driver.pid}`]);
    const started = stdout.toString().split("\n").filter(Boolean).map(Number);
    await this.#send("DELETE", "").catch(() => {});
    // The driver ends the application a little later than it says so. If it was stopped
    // before, the application would stay, and take over the next start.
    await until("the end of the application", () => !started.some(isRunning), 5).catch(() => {
      started.filter(isRunning).forEach((id) => process.kill(id, "SIGKILL"));
    });
    this.#driver.kill();
  }
}

/** Not yet, then. Other errors are thrown again. */
function isTimeout(error) {
  if (error.name !== "TimeoutError") throw error;
  return false;
}

function isRunning(id) {
  try {
    return process.kill(id, 0);
  } catch {
    return false;
  }
}

export async function until(what, condition, seconds = 20) {
  const end = Date.now() + seconds * 1000;
  while (Date.now() < end) {
    if (await condition()) return;
    await sleep(100);
  }
  throw new Error(`waited ${seconds} seconds for ${what}`);
}
