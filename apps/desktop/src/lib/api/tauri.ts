/**
 * The backend of the real application. Every call is a command of the same name in
 * `src-tauri/src/commands.rs`, with the same arguments.
 */
import { Channel, convertFileSrc, invoke } from "@tauri-apps/api/core";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { tick } from "svelte";
import type {
  Archive,
  Backend,
  DropEvent,
  FolderNode,
  Intent,
  Job,
  JobEvent,
  JobRequest,
  JobResult,
  Opened,
  OpenRequest,
  PathInfo,
  Platform,
  Preview,
  Recent,
  Row,
  SearchRequest,
  SearchResults,
  Settings,
  Startup,
  UpdateMode,
  SystemChange,
  SystemState,
} from "./types";

export class TauriBackend implements Backend {
  #platform: Platform = "linux";
  /** Until these are there, events would get lost. */
  readonly #listening: Promise<unknown>[] = [];
  readonly #closes = new Set<() => boolean>();
  /** The sound or film that is shown, if it had to be loaded as a whole. */
  #medium: string | null = null;

  constructor() {
    this.#listen("close", () => {
      if ([...this.#closes].every((handler) => handler())) void this.closeWindow();
    });
  }

  /** Call when the first view is there: the window is shown, and events may come. */
  async ready(): Promise<void> {
    // Not until the next frame, because a hidden window draws none.
    await tick();
    await Promise.all([document.fonts.ready, ...this.#listening]);
    await invoke("ready");
  }

  #listen<T>(event: string, handler: (payload: T) => void): () => void {
    const listening = getCurrentWebviewWindow().listen<T>(event, ({ payload }) => handler(payload));
    this.#listening.push(listening);
    return () => void listening.then((stop) => stop());
  }

  // Start and settings

  async startup(): Promise<Startup> {
    const startup = await invoke<Startup>("startup");
    this.#platform = startup.platform;
    return startup;
  }

  saveSettings(settings: Settings): Promise<void> {
    return invoke("save_settings", { settings });
  }

  systemState(): Promise<SystemState> {
    return invoke("system_state");
  }

  changeSystem(change: SystemChange): Promise<SystemState> {
    return invoke("change_system", { change });
  }

  openSystemSettings(): Promise<void> {
    return invoke("open_system_settings");
  }

  power(action: "sleep" | "shutdown"): Promise<void> {
    return invoke("power", { action });
  }

  checkUpdate(mode: UpdateMode): Promise<string | null> {
    return invoke("check_update", { mode });
  }

  inspectArchive(archive: number, action: "scan" | "mount"): Promise<void> {
    return invoke("inspect_archive", { archive, action });
  }

  exportSettings(path: string): Promise<void> {
    return invoke("export_settings", { path });
  }

  importSettings(path: string): Promise<Settings> {
    return invoke("import_settings", { path });
  }

  licences(): Promise<string> {
    return invoke("licences");
  }

  recent(): Promise<Recent[]> {
    return invoke("recent");
  }

  clearRecent(): Promise<void> {
    return invoke("clear_recent");
  }

  // Archives

  open(request: OpenRequest): Promise<Archive> {
    return invoke("open", { request });
  }

  close(archive: number): Promise<void> {
    return invoke("close", { archive });
  }

  list(archive: number, folder: string): Promise<Row[]> {
    return invoke("list", { archive, folder });
  }

  folders(archive: number, folder: string): Promise<FolderNode[]> {
    return invoke("folders", { archive, folder });
  }

  search(archive: number, request: SearchRequest): Promise<SearchResults> {
    return invoke("search", { archive, request });
  }

  async preview(archive: number, entry: string): Promise<Preview> {
    if (this.#medium) URL.revokeObjectURL(this.#medium);
    this.#medium = null;
    const preview = await invoke<Preview>("preview", { archive, entry });
    // The player of WebKitGTK knows no other addresses than those of files and web pages.
    if (this.#platform !== "linux") return preview;
    if (preview.kind !== "audio" && preview.kind !== "video") return preview;
    const response = await fetch(preview.url);
    if (!response.ok) throw new Error(await response.text());
    this.#medium = URL.createObjectURL(await response.blob());
    return { kind: preview.kind, url: this.#medium };
  }

  thumbnail(archive: number, entry: string, size: number): string {
    const side = Math.min(Math.max(Math.round(size), 1), 2048);
    return convertFileSrc(`${archive}/${side}/${entry}`, "babydeer");
  }

  openEntry(archive: number, entry: string, confirmed: boolean): Promise<Opened> {
    return invoke("open_entry", { archive, entry, confirmed });
  }

  previewEncodings(path: string): Promise<{ encoding: string; names: string[] }[]> {
    return invoke("preview_encodings", { path });
  }

  async dragOut(archive: number, entries: string[]): Promise<void> {
    // The files have to be there before they are dragged. If the button is released
    // meanwhile, nobody drags any more, and Windows would drop them wherever they are.
    const released = new AbortController();
    const options = { capture: true, signal: released.signal };
    for (const event of ["pointerup", "mouseup", "pointercancel"]) {
      addEventListener(event, () => released.abort(), options);
    }
    try {
      await invoke("prepare_drag", { archive, entries });
      if (released.signal.aborted) return;
      await invoke("start_drag");
      // The system has taken the mouse away from the page, which waits for the button.
      dispatchEvent(new PointerEvent("pointercancel", { bubbles: true }));
    } finally {
      released.abort();
    }
  }

  // Files on disk

  inspect(paths: string[]): Promise<PathInfo[]> {
    return invoke("inspect", { paths });
  }

  suggestOutput(inputs: string[], format: string): Promise<string> {
    return invoke("suggest_output", { inputs, format });
  }

  suggestDestination(archive: string): Promise<string> {
    return invoke("suggest_destination", { archive });
  }

  // Jobs

  async start(request: JobRequest, onEvent: (event: JobEvent) => void): Promise<Job> {
    let finish!: (result: JobResult) => void;
    const finished = new Promise<JobResult>((resolve) => (finish = resolve));
    const events = new Channel<JobEvent>((event) => {
      onEvent(event);
      if (event.event === "finished") finish(event.result);
    });
    const id = await invoke<number>("start", { request, events });
    return {
      id,
      finished,
      answer: (question, answer) => invoke("answer", { job: id, question, answer }),
      pause: () => invoke("pause", { job: id }),
      resume: () => invoke("resume", { job: id }),
      cancel: () => invoke("cancel", { job: id }),
    };
  }

  // Dialogs of the system

  chooseFiles(options: { title: string; multiple: boolean; archives: boolean }): Promise<string[]> {
    const { title, multiple, archives } = options;
    return invoke("choose_files", { title, multiple, archives });
  }

  chooseFolder({ title, start }: { title: string; start: string | null }): Promise<string | null> {
    return invoke("choose_folder", { title, start });
  }

  chooseSave(options: {
    title: string;
    suggested: string;
    format: string | null;
  }): Promise<string | null> {
    const { title, suggested, format } = options;
    return invoke("choose_save", { title, suggested, format });
  }

  composeMail(): Promise<void> {
    return invoke("compose_mail");
  }

  reveal(path: string): Promise<void> {
    return invoke("reveal", { path });
  }

  trash(paths: string[]): Promise<void> {
    return invoke("trash", { paths });
  }

  openUrl(url: string): Promise<void> {
    return invoke("open_url", { url });
  }

  copyText(text: string): Promise<void> {
    return invoke("copy_text", { text });
  }

  copiedFiles(): Promise<string[]> {
    return invoke("copied_files");
  }

  passwords(): Promise<{ id: string; name: string }[]> {
    return invoke("passwords");
  }

  addPassword(name: string, password: string): Promise<void> {
    return invoke("add_password", { name, password });
  }

  renamePassword(id: string, name: string): Promise<void> {
    return invoke("rename_password", { id, name });
  }

  removePassword(id: string): Promise<void> {
    return invoke("remove_password", { id });
  }

  // The window

  setTitle(title: string): Promise<void> {
    return invoke("set_title", { title });
  }

  setHeight(height: number): Promise<void> {
    return invoke("set_height", { height });
  }

  newWindow(intent: Intent): Promise<void> {
    return invoke("new_window", { intent });
  }

  closeWindow(): Promise<void> {
    return invoke("close_window");
  }

  onDrop(handler: (event: DropEvent) => void): () => void {
    return this.#listen("drop", handler);
  }

  onClose(handler: () => boolean): () => void {
    this.#closes.add(handler);
    return () => this.#closes.delete(handler);
  }

  onIntent(handler: (intent: Intent) => void): () => void {
    return this.#listen("intent", handler);
  }

  onEntryChanged(handler: (event: { archive: number; entry: string }) => void): () => void {
    return this.#listen("entry-changed", handler);
  }
}
