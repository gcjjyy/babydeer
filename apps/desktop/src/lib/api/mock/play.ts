/**
 * Brings the interface into the state named in the address, so that every state
 * can be opened directly. It does what a user would do, only faster.
 */
import type { App } from "../../app.svelte";
import { t } from "../../i18n/index.svelte";
import { preferences } from "../../preferences.svelte";
import type { ArchiveState } from "../../../views/archive/state.svelte";
import type { Kind, Row } from "../types";
import type { MockBackend } from "./index";

export async function play(
  backend: MockBackend,
  app: App,
  parameters: URLSearchParams,
): Promise<void> {
  const state = parameters.get("state");
  if (parameters.has("preview")) preferences.preview = parameters.get("preview") !== "off";
  if (!state) return;

  await nextFrame();
  const { view } = app;
  if (view.name === "start") return start(backend, state);
  if (view.name !== "archive") return;
  const { archive } = view;
  await until(() => archive.status !== "opening");
  await ACTIONS[state]?.(archive, backend);
}

function start(backend: MockBackend, state: string): void {
  const files = backend.samples();
  const archives = ["photos", "source"].map((id) => backend.pathOf(id));
  const dragged: Record<string, string[]> = {
    "drop-archive": archives.slice(0, 1),
    "drop-archives": archives,
    "drop-file": files.slice(1, 2),
    "drop-files": files,
    "drop-both": [...files, ...archives],
  };
  const paths = dragged[state];
  if (paths) backend.drag(state === "drop-both" ? "drop" : "over", paths, 200, 200);
}

const INSTANTLY = 1e6;

const ACTIONS: Record<string, (archive: ArchiveState, backend: MockBackend) => unknown> = {
  selected: ({ list }) => {
    list.select(firstFile(list) + 1);
    list.extend(firstFile(list) + 3);
  },
  one: (archive) => selectKind(archive, "image"),
  text: (archive) => selectName(archive, /\.(txt|toml|rs)$/),
  audio: (archive) => selectKind(archive, "audio"),
  video: (archive) => selectKind(archive, "video"),
  folder: ({ list }) => list.select(0),
  long: (archive) => selectName(archive, /_0231/),

  filter: (archive) => archive.filter("image"),
  search: (archive) => archive.search("IMG_21"),
  "nothing-found": (archive) => archive.search("invoice"),
  sorted: (archive) => archive.sortBy("size"),
  columns: () => ["method", "checksum"].forEach((column) => preferences.toggleColumn(column)),
  deep: (archive) => archive.enter(`${archive.archive!.startFolder}/src/render/layer`),

  tree: () => (preferences.tree = true),
  pictures: async (archive) => {
    preferences.pictures = 144;
    archive.asPictures = true;
    await archive.enter(archive.list.at(0)!.path);
  },

  menu: () => press(t("common.more")),
  add: () => press(t("archive.add")),
  destination: () => press(t("archive.extractTo")),
  "new-folder": () => press(t("archive.newFolder")),
  context: async (archive) => {
    archive.list.select(firstFile(archive.list));
    await nextFrame();
    const row = document.querySelector('[aria-selected="true"]')!;
    const { x, y } = row.getBoundingClientRect();
    const at = { clientX: x + 160, clientY: y + 16, button: 2, bubbles: true, cancelable: true };
    row.dispatchEvent(new MouseEvent("contextmenu", at));
  },
  rename: (archive) => {
    selectName(archive, /\.docx$/);
    archive.rename();
  },

  encoding: (archive) => (archive.panel = { kind: "encoding" }),
  information: (archive) => (archive.panel = { kind: "information" }),
  comment: (archive) => (archive.panel = { kind: "comment" }),
  trash: (archive) => (archive.panel = { kind: "trash" }),
  "change-password": (archive) => archive.askNewPassword(),
  program: (archive) => archive.openRow(archive.list.at(archive.list.find(isProgram))!),
  delete: (archive) => {
    archive.list.select(firstFile(archive.list));
    archive.list.extend(firstFile(archive.list) + 2);
    archive.askDelete();
  },
  changed: (archive, backend) =>
    backend.changeEntry(archive.archive!.id, archive.list.at(firstFile(archive.list))!.path),
  drop: (_, backend) => backend.drag("over", backend.samples().slice(1), 300, 210),

  working: async (archive, backend) => {
    backend.pace.standstill = 0.42;
    await extract(archive, backend);
    await until(() => (archive.job?.done ?? 0) > 0.4);
  },
  paused: async (archive, backend) => {
    await ACTIONS["working"]!(archive, backend);
    await archive.job?.togglePause();
  },
  conflict: async (archive, backend) => {
    archive.newFolder = "never";
    await extract(archive, backend);
  },
  // How it ends depends on the archive: well, or with damaged files.
  done: extract,
  failed: extract,
  password: extract,
  "wrong-password": async (archive, backend) => {
    if (archive.status === "open") await extract(archive, backend);
    await until(() => document.querySelector('input[type="password"]') !== null);
    const input = document.querySelector<HTMLInputElement>('input[type="password"]')!;
    input.value = "sun";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await nextFrame();
    input.form!.requestSubmit();
  },
};

/** Starts the job and waits until there is something to see. */
async function extract(archive: ArchiveState, backend: MockBackend): Promise<void> {
  backend.pace.speed = INSTANTLY;
  void archive.extract();
  await until(() => !!archive.job?.progress || !!archive.job?.question);
}

function firstFile(list: ArchiveState["list"]): number {
  return Math.max(
    0,
    list.find((row) => !row.folder),
  );
}

/** Selects a file of a kind here or, if there is none, in the first folder. */
async function selectKind(archive: ArchiveState, kind: Kind): Promise<void> {
  const { list } = archive;
  const find = () => list.at(list.find((row) => !row.folder && row.kind === kind));
  if (!find()) await archive.enter(list.at(0)!.path);
  await archive.enter(archive.folder, find()?.path);
}

const isProgram = (row: Row) => row.kind === "program" || /\.exe$/.test(row.name);

function selectName({ list }: ArchiveState, name: RegExp): void {
  list.select(list.find((row) => name.test(row.name)));
}

/** Presses the button with this name or label. */
function press(label: string): void {
  const buttons = [...document.querySelectorAll<HTMLElement>("button")];
  buttons.find((b) => (b.ariaLabel ?? b.textContent.trim()).startsWith(label))?.click();
}

function nextFrame(): Promise<unknown> {
  return new Promise((resolve) => requestAnimationFrame(resolve));
}

async function until(condition: () => boolean): Promise<void> {
  while (!condition()) await nextFrame();
}
