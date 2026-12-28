/**
 * The contract between the interface and the Rust side.
 *
 * `Backend` has two implementations: `tauri.ts` for the real application and
 * `mock.ts` for development and tests in a normal browser. The Rust types live in
 * `crates/babydeer-app/src/desktop`; a test there (`tests/contract`) keeps both in step.
 *
 * Sizes are bytes, times RFC 3339 in UTC. Paths inside archives use "/", have no
 * leading or trailing slash, and "" is the root.
 */

// ── Basics ──────────────────────────────────────────────────────────────────

export type Platform = "windows" | "macos" | "linux";

/** Categories shown as patches. The order is the order in the strip. */
export const KINDS = [
  "document",
  "image",
  "video",
  "audio",
  "code",
  "archive",
  "program",
  "other",
] as const;
export type Kind = (typeof KINDS)[number];

export interface KindShare {
  kind: Kind;
  files: number;
  /** 0 for all kinds if the size of a single file is unknown. */
  size: number;
}

/** `code` is one of the stable error codes, e.g. "wrong_password". */
export interface Problem {
  code: string;
  /** Technical, English. Shown as a detail, never alone. */
  message: string;
  /** File or entry concerned. */
  path: string | null;
}

export interface Method {
  id: string;
  name: string;
}

export interface Cipher extends Method {
  /** Easy to break, offered only because old programs know nothing else. */
  weak: boolean;
}

/**
 * A setting that only some formats have, such as the size of the dictionary. Texts
 * for the known ones are in the namespace `formats`; the others show `description`.
 */
export interface ExtraOption {
  key: string;
  /** What it does and which values it takes, in English. */
  description: string;
}

export interface FormatInfo {
  id: string;
  name: string;
  extensions: string[];
  /** Absent if Baby Deer cannot create this format. */
  write: {
    /**
     * What it compresses with, the usual one first; none for formats that do not
     * compress, such as TAR. Without `levels`, the level makes no difference.
     */
    methods: (Method & { levels: boolean })[];
    ciphers: Cipher[];
    encryptNames: boolean;
    /** Other programs may not accept passwords with more than the characters of ASCII. */
    asciiPasswords: boolean;
    solid: boolean;
    volumes: boolean;
    comment: boolean;
    edit: boolean;
    /** False for formats like .gz that hold exactly one file. */
    multipleFiles: boolean;
    /** Can be made into a program that extracts itself on Windows. */
    selfExtracting: boolean;
    extra: ExtraOption[];
  } | null;
}

// ── Start ───────────────────────────────────────────────────────────────────

export interface Startup {
  version: string;
  platform: Platform;
  /** Preferred languages of the system, best first, e.g. ["ko-KR", "en-US"]. */
  locales: string[];
  settings: Settings;
  /** The settings of a new installation, for going back to them. */
  defaults: Settings;
  formats: FormatInfo[];
  /** Encodings offered for file names, e.g. "cp949". */
  encodings: string[];
  /** Paths of folders the system knows, for offering them and calling them by name. */
  places: { downloads: string | null; documents: string | null; desktop: string | null };
  intent: Intent;
}

/** What a window has been opened for. */
export type Intent =
  | { kind: "home" }
  | { kind: "setup" }
  | { kind: "settings"; page: string | null }
  | { kind: "open"; path: string }
  /** Several archives at once: asks what to do with them. */
  | { kind: "extract-to"; archives: string[] }
  | { kind: "archives"; paths: string[] }
  | { kind: "create"; inputs: string[] }
  | { kind: "convert"; archives: string[] }
  /** Checksums of files, or of the files a list of checksums names. */
  | { kind: "hash"; files: string[] }
  /** Started from the right-click menu: runs at once in a small window. */
  | { kind: "task"; request: JobRequest };

// ── Settings ────────────────────────────────────────────────────────────────

export type FolderMode = "smart" | "always" | "never";
export type ConflictPolicy = "ask" | "rename" | "overwrite" | "newer" | "skip";

export interface Settings {
  setupDone: boolean;
  /** Language code, or null for the language of the system. */
  language: string | null;
  theme: "system" | "light" | "dark";
  accent: "green" | "blue" | "violet";
  checkUpdates: boolean;
  autoInstallUpdates: boolean;
  /** Remember recently opened archives and this window’s extraction history. */
  remember: boolean;
  autoPictures: boolean;
  extract: {
    folder: FolderMode;
    conflicts: ConflictPolicy;
    /** Where to extract to: next to the archive, or a fixed folder. */
    destination: { kind: "beside" } | { kind: "folder"; path: string };
    openFolder: boolean;
    closeWindow: boolean;
    maxFiles: number;
    maxMib: number;
    trashArchive: boolean;
    skipJunk: boolean;
    /** Patterns of files to leave out. */
    exclude: string[];
    /** What a double click on an archive does. */
    doubleClick: "open" | "extract";
    encoding: string | null;
  };
  create: CreateOptions & {
    skipJunk: boolean;
    exclude: string[];
    /** Where new archives go: next to the files, or a fixed folder. */
    destination: { kind: "beside" } | { kind: "folder"; path: string };
    dateSuffix: "none" | "date" | "datetime" | "custom";
    nameTemplate: string;
    /** Pack what symbolic links lead to instead of the links. */
    followLinks: boolean;
  };
  presets: Preset[];
  extractPresets: ExtractPreset[];
  useSavedPasswords: boolean;
  /** 0 = automatic. */
  threads: number;
  /** Leave the processor to other programs while working. */
  lowPriority: boolean;
}

export interface CreateOptions {
  format: string;
  /** 0 = store, 9 = smallest. */
  level: number;
  method: string | null;
  cipher: string | null;
  encryptNames: boolean;
  solid: boolean | null;
  volumeSize: number | null;
  /** Values for the format's `extra`; what is missing has its default. */
  extra: Record<string, string>;
  test: boolean;
  trashSource: boolean;
}

export interface ExtractPreset {
  name: string;
  path: string;
  folder: FolderMode;
  conflicts: "ask" | "rename" | "skip";
}

export interface Preset {
  name: string;
  options: CreateOptions;
  /** Offer it in the right-click menu. */
  inMenu: boolean;
}

/** A program that extracts itself, for people without an archiver. */
export interface SelfExtractor {
  /** Title of its window; empty for the name of the archive. */
  title: string;
  /** Shown before extracting. */
  message: string;
  /**
   * Suggested folder. May begin with "%Desktop%", "%Documents%", "%Temp%" or
   * "%ProgramFiles%"; empty for the folder the program is in.
   */
  folder: string;
  /** Entry to start afterwards. */
  run: string | null;
}

// ── Setup ───────────────────────────────────────────────────────────────────

/** File types and menus as the system sees them now. */
export interface SystemState {
  associations: Association[];
  menu: { installed: boolean; items: MenuItem[] };
  commandLine: { installed: boolean; path: string | null };
  /** True if the user has to confirm changes in the settings of the system. */
  needsConfirmation: boolean;
  /** None of the file managers here can have more entries in its menu. */
  noMenu: boolean;
  /** What Baby Deer suggests here, for setup and for going back to it. */
  recommended: SystemChange;
}

export interface Association {
  /** Several extensions belong together, e.g. "tgz" and "tar.gz". */
  id: string;
  extensions: string[];
  name: string;
  group: "essential" | "more" | "disc";
  /** Baby Deer opens this type. */
  ours: boolean;
  /** Name of the program that opens it otherwise, if known. */
  current: string | null;
}

export interface MenuItem {
  id:
    | "extract-here"
    | "extract-smart"
    | "extract-folder"
    | "extract-to"
    | "open"
    | "test"
    | "convert"
    | "compress"
    | "compress-zip"
    | "compress-7z"
    | "compress-each"
    | "checksums";
  enabled: boolean;
}

export interface SystemChange {
  /** Ids of associations Baby Deer should have. */
  associations: string[];
  menu: { installed: boolean; items: MenuItem[] };
  commandLine: boolean;
}

// ── Archives ────────────────────────────────────────────────────────────────

export interface OpenRequest {
  path: string;
  /**
   * A wrong one is refused with "wrong_password", even if only the content is
   * encrypted and the names could be read without it.
   */
  password: string | null;
  /** Overrides the detected encoding of file names. */
  encoding: string | null;
}

export interface Archive {
  /** Identifies the open archive in all other calls. */
  id: number;
  /**
   * For an archive inside of another one, the path of the outermost archive and,
   * after it, the path in there: "/home/mina/laptop.7z/Programs/drivers.zip". Such
   * paths are also accepted wherever an archive is expected.
   */
  path: string;
  name: string;
  format: string;
  formatName: string;
  methods: string[];
  encrypted: boolean;
  namesEncrypted: boolean;
  solid: boolean;
  volumes: string[];
  comment: string | null;
  /** Detected encoding, or null if the archive uses Unicode. */
  encoding: string | null;
  files: number;
  folders: number;
  /** Null if the archive does not record it for every file. */
  size: number | null;
  packedSize: number;
  kinds: KindShare[];
  canMount: boolean;
  canEdit: boolean;
  canComment: boolean;
  /** Folder to show first: everything in one folder starts inside it. */
  startFolder: string;
  /** Names of the archives this one is in, outermost first. Such archives cannot be changed. */
  inside: string[];
  warnings: Problem[];
}

/** A folder in the tree at the left. */
export interface FolderNode {
  path: string;
  name: string;
  /** Has folders inside. */
  more: boolean;
}

/** What happened to an entry that was to be opened. */
export type Opened =
  /** Its program or, for an archive, another window shows it. */
  | { kind: "opened" }
  /**
   * It is a program or script, which is only started when `openEntry` is called
   * again with `confirmed`. `type` is what the system calls it, e.g. "Batch file".
   */
  | { kind: "program"; name: string; type: string | null };

export interface Row {
  path: string;
  name: string;
  folder: boolean;
  kind: Kind;
  /** For folders the sum of their content. Null if it is not recorded. */
  size: number | null;
  packedSize: number | null;
  /** Files in a folder, including those in its subfolders. */
  files: number | null;
  modified: string | null;
  method: string | null;
  checksum: string | null;
  encrypted: boolean;
  linkTarget: string | null;
  comment: string | null;
}

export interface SearchRequest {
  /** Matches anywhere in the name; may contain * and ?. */
  text: string;
  kind: Kind | null;
  /** Only below this folder. */
  folder: string;
  minSize: number | null;
  maxSize: number | null;
  /** Local days expressed in Unix milliseconds, with an exclusive end. */
  modifiedFrom: number | null;
  modifiedUntil: number | null;
  content: string;
  offset: number;
}

export interface SearchResults {
  rows: Row[];
  truncated: boolean;
  next: number | null;
  skipped: number;
}

export type Preview =
  | { kind: "text"; text: string; truncated: boolean }
  /** `url` can be used in <img>, <audio> or <video>. */
  | { kind: "image" | "audio" | "video"; url: string }
  | { kind: "none"; reason: "folder" | "too-big" | "unknown-type" | "encrypted" | "solid" };

// ── Jobs ────────────────────────────────────────────────────────────────────

export type JobRequest =
  | {
      kind: "extract";
      /** Files on disk; several are extracted one after the other. */
      archives: string[];
      /** Entries of the single archive, or null for all. Folders include their content. */
      entries: string[] | null;
      /** Folder being shown, which is not recreated in the destination. */
      base: string | null;
      destination: string | null;
      folder: FolderMode;
      conflicts: ConflictPolicy;
      password: string | null;
      encoding: string | null;
      openFolder: boolean;
      trashArchive: boolean;
    }
  | {
      kind: "create";
      inputs: string[];
      /** Target file; with `each` the target folder, or null for next to the inputs. */
      output: string | null;
      each: boolean;
      options: CreateOptions;
      password: string | null;
      savedPassword: string | null;
      comment: string | null;
      exclude: string[];
      /** Makes an .exe instead of a plain archive. */
      selfExtracting: SelfExtractor | null;
      conflicts: ConflictPolicy;
    }
  | { kind: "edit"; archive: number; change: ArchiveChange }
  | { kind: "test"; archives: string[]; password: string | null }
  | {
      kind: "convert";
      archives: string[];
      /** Target folder, or null for next to the archive. */
      destination: string | null;
      options: CreateOptions;
      password: string | null;
      /** `keep` takes the password of the original. */
      newPassword:
        | { kind: "keep" }
        | { kind: "none" }
        | { kind: "set"; password: string }
        | { kind: "saved"; id: string };
      conflicts: ConflictPolicy;
    }
  | { kind: "repair"; archive: string }
  | { kind: "hash"; files: string[]; algorithms: Algorithm[] }
  | { kind: "hash-entries"; archive: number; entries: string[] | null; algorithms: Algorithm[] }
  /** Compares files with the lists of checksums that name them. */
  | { kind: "verify"; lists: string[] }
  /** Unpacks entries to a private folder and puts them on the clipboard as files. */
  | { kind: "copy"; archive: number; entries: string[] };

export const ALGORITHMS = [
  "sha256",
  "sha512",
  "sha1",
  "md5",
  "crc32",
  "blake3",
  "sha3-256",
  "xxh3",
] as const;
export type Algorithm = (typeof ALGORITHMS)[number];

export type ArchiveChange =
  | { kind: "add"; files: string[]; folder: string; options: CreateOptions }
  | { kind: "delete"; entries: string[] }
  | { kind: "rename"; entry: string; name: string }
  | { kind: "create-folder"; path: string }
  | { kind: "comment"; text: string | null }
  /** Encrypts everything again, or decrypts it for good if `password` is null. */
  | { kind: "password"; password: string | null; cipher: string | null; encryptNames: boolean }
  /** Replaces entries with what became of them after `openEntry`. */
  | { kind: "update"; entries: string[] };

export type JobEvent =
  | {
      event: "progress";
      doneBytes: number;
      totalBytes: number | null;
      doneFiles: number;
      totalFiles: number | null;
      /** Entry or file being processed. */
      current: string | null;
      /** Name of the archive, if several are processed. */
      archive: string | null;
      /** Bytes per second, averaged over the last seconds. */
      speed: number;
      /** Estimated seconds left. */
      remaining: number | null;
    }
  | { event: "question"; id: number; question: Question }
  | { event: "finished"; result: JobResult };

export type Question =
  | {
      kind: "review";
      archive: string;
      entries: string[];
      count: number;
      other: boolean;
      restrict: boolean;
    }
  | {
      kind: "password";
      archive: string;
      entry: string | null;
      /** The previous answer was wrong. */
      retry: boolean;
    }
  | {
      kind: "conflict";
      existing: { path: string; size: number | null; modified: string | null };
      incoming: { path: string; size: number | null; modified: string | null };
    };

export type Answer =
  | { kind: "review"; action: "extract" | "omit" | "restrict" }
  | { kind: "password"; password: string; save: boolean }
  | { kind: "conflict"; action: "rename" | "overwrite" | "skip"; all: boolean }
  /** Leave this archive out and go on with the next one. */
  | { kind: "skip" }
  /** Stop the whole job. */
  | { kind: "cancel" };

export interface JobResult {
  outcome: "done" | "incomplete" | "failed" | "cancelled";
  /** Why the whole job failed. */
  error: Problem | null;
  /** Single files that failed. */
  problems: Problem[];
  files: number;
  bytes: number;
  /** Folder the files were extracted to, that is, the new one if there is one. */
  destination: string | null;
  /** Files or folders created, for "Show in folder". */
  outputs: string[];
  /** Actual file names on disk after extraction, for this window's history. */
  written: string[];
  fullyExtracted: boolean;
  /** Size of the created archive. */
  outputSize: number | null;
  seconds: number;
  hashes: Checksum[];
}

export interface Checksum {
  /** A file, or a path in an archive. */
  path: string;
  algorithm: Algorithm;
  /** Null if the file is missing or cannot be read; `problems` says why. */
  value: string | null;
  /** What the list says it should be, for the job `verify`. */
  expected: string | null;
}

export interface Job {
  readonly id: number;
  /** Resolves with the result of the "finished" event. */
  readonly finished: Promise<JobResult>;
  answer(question: number, answer: Answer): Promise<void>;
  pause(): Promise<void>;
  resume(): Promise<void>;
  cancel(): Promise<void>;
}

// ── The backend ─────────────────────────────────────────────────────────────

export interface Recent {
  path: string;
  name: string;
  format: string;
  openedAt: string;
  exists: boolean;
}

export interface PathInfo {
  path: string;
  name: string;
  folder: boolean;
  /** Known only after folders have been counted. */
  size: number;
  files: number;
  kinds: KindShare[];
  /** The file is an archive Baby Deer can open. */
  archive: boolean;
  /** The file is a list of checksums, such as SHA256SUMS. */
  checksums: boolean;
}

export interface DropEvent {
  phase: "enter" | "over" | "leave" | "drop";
  paths: string[];
  x: number;
  y: number;
}

export type UpdateMode = "check" | "install" | "prepare" | "apply" | "discard";

/** All methods reject with a `Problem`. */
export interface Backend {
  startup(): Promise<Startup>;
  saveSettings(settings: Settings): Promise<void>;

  systemState(): Promise<SystemState>;
  /** Returns the state afterwards; types the system refused stay with `ours: false`. */
  changeSystem(change: SystemChange): Promise<SystemState>;
  openSystemSettings(): Promise<void>;
  power(action: "sleep" | "shutdown"): Promise<void>;
  checkUpdate(mode: UpdateMode): Promise<string | null>;
  inspectArchive(archive: number, action: "scan" | "mount"): Promise<void>;
  /** Writes the settings to a file. Passwords are not among them. */
  exportSettings(path: string): Promise<void>;
  /** Reads them back and returns the result, which is saved already. */
  importSettings(path: string): Promise<Settings>;
  /** Licences of everything that is built in, as plain text. */
  licences(): Promise<string>;

  recent(): Promise<Recent[]>;
  clearRecent(): Promise<void>;

  open(request: OpenRequest): Promise<Archive>;
  close(archive: number): Promise<void>;
  list(archive: number, folder: string): Promise<Row[]>;
  /** The folders in a folder, for the tree; none if it does not exist (any more). */
  folders(archive: number, folder: string): Promise<FolderNode[]>;
  search(archive: number, request: SearchRequest): Promise<SearchResults>;
  preview(archive: number, entry: string): Promise<Preview>;
  /**
   * Address of a picture for <img>, made for the grid: it is loaded and unpacked
   * when the browser asks for it. `size` is the longer side in physical pixels.
   */
  thumbnail(archive: number, entry: string, size: number): string;
  /**
   * Opens an entry with its default program; changes can be saved back. If the
   * archive cannot be changed, the program gets a file it can only read. An
   * archive opens in a window of its own.
   */
  openEntry(archive: number, entry: string, confirmed: boolean): Promise<Opened>;
  /** How names look with other encodings, for choosing one. */
  previewEncodings(path: string): Promise<{ encoding: string; names: string[] }[]>;
  /** Starts dragging entries out of the window. */
  dragOut(archive: number, entries: string[]): Promise<void>;

  /** Describes files chosen or dropped by the user. */
  inspect(paths: string[]): Promise<PathInfo[]>;
  /** A free file name for a new archive made from these files. */
  suggestOutput(inputs: string[], format: string): Promise<string>;
  /** Where an archive would be extracted to with these settings. */
  suggestDestination(archive: string): Promise<string>;

  start(request: JobRequest, onEvent: (event: JobEvent) => void): Promise<Job>;

  chooseFiles(options: { title: string; multiple: boolean; archives: boolean }): Promise<string[]>;
  chooseFolder(options: { title: string; start: string | null }): Promise<string | null>;
  /** `format` is the id of an archive format, or null for other files. */
  chooseSave(options: {
    title: string;
    suggested: string;
    format: string | null;
  }): Promise<string | null>;
  /** Show a file in Explorer, Finder or the file manager. */
  reveal(path: string): Promise<void>;
  /** Ask to attach the most recently created archives to a new message. */
  composeMail(): Promise<void>;
  /** Moves files to the trash. */
  trash(paths: string[]): Promise<void>;
  openUrl(url: string): Promise<void>;
  copyText(text: string): Promise<void>;
  /** Files copied in the file manager, or none. */
  copiedFiles(): Promise<string[]>;

  passwords(): Promise<{ id: string; name: string }[]>;
  addPassword(name: string, password: string): Promise<void>;
  renamePassword(id: string, name: string): Promise<void>;
  removePassword(id: string): Promise<void>;

  setTitle(title: string): Promise<void>;
  /** Height of the task window, which grows for panels. */
  setHeight(height: number): Promise<void>;
  /** Opens another window. */
  newWindow(intent: Intent): Promise<void>;
  closeWindow(): Promise<void>;

  onDrop(handler: (event: DropEvent) => void): () => void;
  /**
   * The user wants to close the window. If the handler returns false it stays open,
   * so that the interface can ask first and call `closeWindow` later.
   */
  onClose(handler: () => boolean): () => void;
  /** Another program asked this window to open something. */
  onIntent(handler: (intent: Intent) => void): () => void;
  /**
   * A file opened with `openEntry` was changed by another program. `archive` is
   * the one it was opened from, even if that is closed by now: after every change
   * the interface opens the archive again and closes the previous one.
   */
  onEntryChanged(handler: (event: { archive: number; entry: string }) => void): () => void;
}
