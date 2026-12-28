/** Formats, settings and file types as the real program would report them. */
import type { FormatInfo, MenuItem, Platform, Settings, SystemChange, SystemState } from "../types";
import real from "./formats.json";

/** What the engine can do. A test in `crates/babydeer-app/tests/contract` writes the file. */
export const FORMATS: FormatInfo[] = real.formats;
export const ENCODINGS: string[] = real.encodings;

export const SETTINGS: Settings = {
  setupDone: true,
  language: null,
  theme: "system",
  accent: "green",
  checkUpdates: false,
  autoInstallUpdates: false,
  remember: true,
  autoPictures: false,
  extract: {
    folder: "smart",
    conflicts: "ask",
    destination: { kind: "beside" },
    openFolder: false,
    closeWindow: false,
    maxFiles: 0,
    maxMib: 0,
    trashArchive: false,
    skipJunk: true,
    exclude: [],
    doubleClick: "open",
    encoding: null,
  },
  create: {
    format: "zip",
    level: 5,
    method: null,
    cipher: null,
    encryptNames: true,
    solid: null,
    volumeSize: null,
    extra: {},
    test: false,
    trashSource: false,
    skipJunk: true,
    exclude: [],
    destination: { kind: "beside" },
    dateSuffix: "none",
    nameTemplate: "%Y-%m-%d_{name}",
    followLinks: false,
  },
  presets: [],
  extractPresets: [],
  useSavedPasswords: true,
  threads: 0,
  lowPriority: false,
};

const MENU: MenuItem[] = [
  { id: "extract-here", enabled: true },
  { id: "extract-smart", enabled: true },
  { id: "extract-folder", enabled: false },
  { id: "extract-to", enabled: true },
  { id: "open", enabled: true },
  { id: "test", enabled: false },
  { id: "convert", enabled: false },
  { id: "compress", enabled: true },
  { id: "compress-zip", enabled: true },
  { id: "compress-7z", enabled: false },
  { id: "compress-each", enabled: false },
  { id: "checksums", enabled: false },
];

/** As if archives could also become programs that extract themselves. */
export function withPrograms(formats: FormatInfo[]): FormatInfo[] {
  return formats.map(({ write, ...format }) => ({
    ...format,
    write: write && { ...write, selfExtracting: ["zip", "7z", "egg", "alz"].includes(format.id) },
  }));
}

const canOpen = (extension: string) =>
  FORMATS.some((format) => format.extensions.includes(extension));

/** `refuses`: the system insists on being asked, and gives ZIP to nobody. */
export function systemState(platform: Platform, refuses: boolean, noMenu = false): SystemState {
  const viewer = { windows: "File Explorer", macos: "Archive Utility", linux: "File Roller" };
  const system = viewer[platform];
  const alzip = platform === "windows" ? "ALZip" : null;
  const association = (
    extensions: string,
    name: string,
    group: "essential" | "more" | "disc",
    current: string | null = null,
  ) => ({
    id: extensions.split(" ")[0]!,
    extensions: extensions.split(" "),
    name,
    group,
    current,
    ours: false,
  });
  const associations = [
    association("zip", "ZIP", "essential", system),
    association("7z", "7z", "essential"),
    association("rar", "RAR", "essential"),
    association("egg", "EGG", "essential", alzip),
    association("alz", "ALZ", "essential", alzip),
    association("tgz tar.gz gz", "TAR.GZ", "essential", platform === "windows" ? null : system),
    association("tar", "TAR", "more"),
    association("tbz tbz2 tar.bz2 bz2", "TAR.BZ2", "more"),
    association("txz tar.xz xz", "TAR.XZ", "more"),
    association("tzst tar.zst zst", "TAR.ZST", "more"),
    association("lzh lha", "LZH", "more"),
    association("zipx", "ZIPX", "more"),
    association("cab", "CAB", "more"),
    association("arj", "ARJ", "more"),
    association("ace", "ACE", "more"),
    association("zoo", "ZOO", "more"),
    association("ha", "HA", "more"),
    association("iso", "ISO", "disc", platform === "linux" ? null : system),
    association("dmg", "DMG", "disc", platform === "macos" ? "DiskImageMounter" : null),
    association("lcd", "LCD", "disc"),
    association("wim esd", "WIM", "disc"),
  ].filter(({ extensions }) => extensions.some(canOpen));
  return {
    associations,
    menu: { installed: false, items: MENU },
    commandLine: { installed: false, path: null },
    needsConfirmation: refuses,
    noMenu,
    recommended: {
      associations: associations.filter((a) => a.group === "essential").map((a) => a.id),
      menu: { installed: !noMenu, items: MENU },
      commandLine: false,
    },
  };
}

/** The system does what it is asked, except for what it insists on asking the user. */
export function applyChange(state: SystemState, change: SystemChange): SystemState {
  return {
    ...state,
    associations: state.associations.map((a) => ({
      ...a,
      ours: change.associations.includes(a.id) && !(state.needsConfirmation && a.id === "zip"),
    })),
    menu: change.menu,
    commandLine: {
      installed: change.commandLine,
      path: change.commandLine ? "/usr/local/bin/babydeer" : null,
    },
  };
}

export const LICENCES = [
  "Baby Deer",
  "MIT License",
  "",
  ...["flate2", "zstd", "lzma-rust2", "ppmd-rust", "aes", "sha2", "tauri", "svelte"].flatMap(
    (name) => [
      `${name}`,
      "Licensed under the MIT license or the Apache License 2.0, at your option.",
      "",
    ],
  ),
  "Wanted Sans",
  "SIL Open Font License 1.1",
].join("\n");
