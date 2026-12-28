/** The made-up computer: its folders, the archives in them and other files. */
import { kindOf } from "../../kinds";
import { fileName, parentFolder } from "../../paths";
import { ALGORITHMS, KINDS } from "../types";
import type { Algorithm, PathInfo, Platform } from "../types";
import { archives, type MockArchive } from "./archives";
import { hash, KB, MB, photos, random, type Entry } from "./entries";
import type { Step } from "./job";
import { FORMATS } from "./system";

/** An archive on the disk. */
export class Stored {
  #entries: Entry[] | null = null;
  /** Folders without files, which are not in the paths of entries. */
  folders = new Set<string>();
  comment: string | null;
  password: string | undefined;
  hidesNames: boolean;

  constructor(
    readonly definition: MockArchive,
    readonly path: string,
  ) {
    this.comment = definition.comment ?? null;
    this.password = definition.password;
    this.hidesNames = definition.hidesNames ?? false;
  }

  get name(): string {
    return this.definition.name;
  }

  /** Made up when somebody looks at them for the first time. */
  get entries(): Entry[] {
    return (this.#entries ??= this.definition.entries());
  }

  set entries(entries: Entry[]) {
    this.#entries = entries;
  }
}

/** Files that contain the checksums of others. */
const CHECKSUM_LIST = /^(sha\d+|md5|b3)sums?(\.txt)?$|\.(sha\d+|md5|sfv|b3)$/i;

export class Computer {
  readonly disk = new Map<string, Stored>();
  /** Files and folders outside of archives, with what a conflict panel shows. */
  readonly files = new Map<string, { size: number | null; modified: string | null }>();
  readonly definitions: Record<string, MockArchive>;

  constructor(
    readonly platform: Platform,
    readonly language: string,
  ) {
    this.definitions = archives(language);
    for (const [id, definition] of Object.entries(this.definitions)) {
      const path = this.pathOf(id);
      this.add(path, definition);
    }
    this.#leaveSomePhotos();
  }

  /** Some photos have been extracted before; a few of them were changed since. */
  #leaveSomePhotos(): void {
    const { folder } = this.definitions.photos!;
    const [older, newer] = ["2026-04-28T08:15:00Z", "2026-06-02T17:40:00Z"];
    const { entries } = this.disk.get(this.pathOf("photos"))!;
    entries.slice(-12).forEach((entry, i) => {
      if (i % 3 === 0) return;
      const known = { size: Math.round(entry.size * 0.93), modified: i % 2 ? older : newer };
      this.files.set(this.join(this.places[folder], entry.path), known);
    });
  }

  get places(): Record<MockArchive["folder"], string> {
    const home = { linux: "/home/mina", macos: "/Users/mina", windows: "C:\\Users\\mina" };
    const at = (name: string) => this.join(home[this.platform], name);
    // Only Linux translates the names on the disk.
    return this.platform === "linux" && this.language === "ko"
      ? { downloads: at("다운로드"), documents: at("문서"), desktop: at("바탕화면") }
      : { downloads: at("Downloads"), documents: at("Documents"), desktop: at("Desktop") };
  }

  join(folder: string, name: string): string {
    return this.platform === "windows"
      ? `${folder}\\${name.replaceAll("/", "\\")}`
      : `${folder}/${name}`;
  }

  /** Path of an archive by the name used in the address. */
  pathOf(id: string): string {
    const definition = this.definitions[id];
    if (!definition) return id;
    const { folder, name, inside = [] } = definition;
    return this.join(this.places[folder], [...inside, name].join("/"));
  }

  /** Files a user could have chosen. */
  samples(): string[] {
    const names =
      this.language === "ko"
        ? ["휴가 사진", "보고서.docx", "발표 자료.pptx", "회의 녹음.m4a", "예산.xlsx"]
        : ["Holiday pictures", "Report.docx", "Slides.pptx", "Interview.m4a", "Budget.xlsx"];
    return names.map((name) => this.join(this.places.documents, name));
  }

  /** A list of checksums among downloaded files. */
  get checksumList(): string {
    return this.join(this.places.downloads, "SHA256SUMS");
  }

  add(path: string, definition: MockArchive): Stored {
    const stored = new Stored(definition, path);
    this.disk.set(path, stored);
    return stored;
  }

  isArchive(name: string): boolean {
    // Documents are often ZIP archives, but nobody calls them that.
    if (kindOf(name) === "document") return false;
    const lower = name.toLowerCase();
    return FORMATS.some((f) => f.extensions.some((e) => lower.endsWith(`.${e}`)));
  }

  exists(path: string): boolean {
    return this.disk.has(path) || this.files.has(path);
  }

  freeFile(path: string): string {
    const [, start, extension] = /^(.*?)((?:\.tar)?\.[a-z0-9]{1,8})?$/i.exec(path)!;
    return this.#free((number) => `${start}${number}${extension ?? ""}`);
  }

  freeFolder(path: string): string {
    return this.#free((number) => path + number);
  }

  #free(name: (number: string) => string): string {
    for (let n = 1; ; n++) {
      const candidate = name(n === 1 ? "" : ` (${n})`);
      if (!this.exists(candidate)) return candidate;
    }
  }

  describe(path: string): PathInfo {
    const name = fileName(path);
    const stored = this.disk.get(path);
    const checksums = CHECKSUM_LIST.test(name);
    const folder = !checksums && !/\.[^.]{1,8}$/.test(name);
    const files = folder ? 24 + (hash(name) % 40) : 1;
    const steps = folder ? photos(name, { first: 1, count: files, day: "2026-08-02" }) : [];
    let size = Math.max(2000, hash(name) % (24 * MB));
    if (folder) size = steps.reduce((sum, step) => sum + step.size, 0);
    if (checksums) size = 2 * KB;
    if (stored) size = Math.round(stored.entries.reduce((sum, e) => sum + e.size * e.ratio, 0));
    const kind = folder ? "image" : kindOf(name);
    return {
      path,
      name,
      folder,
      size,
      files,
      kinds: KINDS.filter((k) => k === kind).map((k) => ({ kind: k, files, size })),
      archive: this.isArchive(name),
      checksums,
    };
  }

  /** The files a job finds at a path: the file itself, or what is in the folder. */
  contents(path: string, archive: string): Step[] {
    const { folder, files, size, name } = this.describe(path);
    if (!folder) return [{ path, size, archive }];
    return photos(name, { first: 1, count: files, day: "2026-08-02" }).map((photo) => ({
      path: this.join(parentFolder(path), photo.path),
      size: photo.size,
      archive,
    }));
  }
}

const HEX_DIGITS: Record<Algorithm, number> = {
  sha256: 64,
  sha512: 128,
  sha1: 40,
  md5: 32,
  crc32: 8,
  blake3: 64,
  "sha3-256": 64,
  xxh3: 16,
};

/** Looks like a checksum and is always the same for the same file. */
export function checksum(path: string, algorithm: Algorithm): string {
  const next = random(1 + hash(`${path}:${ALGORITHMS.indexOf(algorithm)}`));
  const digits = Array.from({ length: HEX_DIGITS[algorithm] }, () => Math.floor(next() * 16));
  return digits.map((digit) => digit.toString(16)).join("");
}
