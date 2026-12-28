/** What can be chosen for a new archive, and what is left of it in a certain format. */
import type { CreateOptions, FormatInfo, Platform, Preset, Settings } from "$lib/api/types";

const MB = 1024 ** 2;

/** Four words instead of ten levels. */
const LEVELS = { store: 0, fast: 1, normal: 5, smallest: 9 } as const;
export type Effort = keyof typeof LEVELS;
export const EFFORTS = Object.keys(LEVELS) as Effort[];

export function levelOf(effort: Effort): number {
  return LEVELS[effort];
}

export function effortOf(level: number): Effort {
  if (level === 0) return "store";
  return level < 4 ? "fast" : level < 7 ? "normal" : "smallest";
}

/** Without the settings that are only made once for all archives. */
export function optionsOf(create: Settings["create"]): CreateOptions {
  const { skipJunk, exclude, destination, followLinks, dateSuffix, nameTemplate, ...options } =
    create;
  return options;
}

/**
 * The options as far as the format has them. The others are not lost: the view keeps
 * them for a format that does.
 */
export function fitTo(format: FormatInfo, options: CreateOptions): CreateOptions {
  const write = format.write!;
  const known = (list: { id: string }[], id: string | null) =>
    list.some((item) => item.id === id) ? id : null;
  const compresses = write.methods.some((method) => method.levels);
  return {
    ...options,
    format: format.id,
    level: compresses ? options.level : 0,
    method: options.level > 0 ? known(write.methods, options.method) : null,
    cipher: known(write.ciphers, options.cipher),
    encryptNames: write.encryptNames && options.encryptNames,
    solid: write.solid ? options.solid : null,
    volumeSize: write.volumes ? options.volumeSize : null,
    extra: Object.fromEntries(
      Object.entries(options.extra)
        .filter(([key, value]) => value !== "" && write.extra.some((extra) => extra.key === key))
        .sort(([a], [b]) => (a < b ? -1 : 1)),
    ),
  };
}

/** Whether two sets of options lead to the same archive. */
export function areSame(a: CreateOptions, b: CreateOptions): boolean {
  const flat = ({ extra, ...rest }: CreateOptions) =>
    JSON.stringify([...Object.entries(rest), ...Object.entries(extra)].sort());
  return flat(a) === flat(b);
}

export const SPLITS = {
  part: 10 * MB,
  mail: 25 * MB,
  big: 100 * MB,
  disc: 700 * MB,
  /** The largest file FAT32 can hold. */
  fat: 4096 * MB - 1,
} as const;

/** Settings everybody has. Everything that is not mentioned is as usual. */
export const BUILT_IN = {
  fast: { format: "zip", level: 1, volumeSize: null },
  smallest: { format: "7z", level: 9, method: null, solid: true, volumeSize: null },
  email: { format: "zip", level: 5, method: null, volumeSize: SPLITS.mail },
} satisfies Record<string, Partial<CreateOptions>>;

export interface NamedOptions {
  /** Its name, or one of the names above for those everybody has. */
  id: string;
  own: Preset | null;
  options: CreateOptions;
}

/** All presets: how it is usually done, those everybody has, and those of the user. */
export function allPresets(usual: CreateOptions, own: readonly Preset[]): NamedOptions[] {
  return [
    { id: "usual", own: null, options: usual },
    ...Object.entries(BUILT_IN).map(([id, options]) => ({
      id,
      own: null,
      options: { ...usual, ...options },
    })),
    ...own.map((preset) => ({ id: preset.name, own: preset, options: preset.options })),
  ];
}

/** Smaller parts are refused by the engine. */
const SMALLEST_PART = 64 * 1024;
/** Units by their first letter, also as in "МБ". */
const UNITS = ["", "kк", "mм", "gг", "tт"];

/**
 * "200 MB", "1.5g", "1,5 Go" or "200 МБ" in bytes; a bare number means megabytes. Null if it
 * is none.
 */
export function parseSize(text: string): number | null {
  const parts = /^\s*(\d+(?:[.,]\d+)?)\s*([kmgtкмгт])?i?[boб]?\s*$/iu.exec(text);
  const [, number, unit = "m"] = parts ?? [];
  if (number === undefined) return null;
  const power = UNITS.findIndex((letters) => letters.includes(unit.toLowerCase()));
  const size = Math.round(Number(number.replace(",", ".")) * 1024 ** power);
  return size >= SMALLEST_PART && Number.isSafeInteger(size) ? size : null;
}

/** "*.tmp, build; node_modules" as a list. Names can contain spaces. */
export function parsePatterns(text: string): string[] {
  const patterns = text.split(/[,;\n]/).map((pattern) => pattern.trim());
  return [...new Set(patterns.filter(Boolean))];
}

export type NameProblem = "empty" | "characters" | "reserved";

/** What a system does not accept in names. */
export function forbiddenIn(platform: Platform): string {
  return platform === "windows" ? '< > : " / \\ | ? *' : "/";
}

/** What is wrong with the name of a file, or null. */
export function whyNotFile(name: string, platform: Platform): NameProblem | null {
  const trimmed = name.trim();
  if (trimmed === "") return "empty";
  const forbidden = forbiddenIn(platform).split(" ");
  if (forbidden.some((character) => name.includes(character))) return "characters";
  if (/^\.\.?$/.test(trimmed)) return "reserved";
  const isDevice = /^(con|prn|aux|nul|com\d|lpt\d)(\.|$)/i.test(trimmed);
  return platform === "windows" && isDevice ? "reserved" : null;
}
