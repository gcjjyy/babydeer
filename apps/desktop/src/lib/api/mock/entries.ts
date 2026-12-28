/** Building blocks for the content of made-up archives. */

export interface Entry {
  path: string;
  size: number;
  /** Milliseconds since 1970. */
  modified: number;
  /** Compressed size as a part of the size. */
  ratio: number;
  link?: string;
  /** Extracting it ends with this error code. */
  damaged?: string;
}

/** Numbers that look random and are the same in every run. */
export function random(seed: number): () => number {
  let state = seed;
  return () => (state = (state * 48271) % 2147483647) / 2147483647;
}

export function hash(text: string): number {
  let state = 2166136261;
  for (let i = 0; i < text.length; i++) state = Math.imul(state ^ text.charCodeAt(i), 16777619);
  return state >>> 0;
}

export const KB = 1024;
export const MB = 1024 * KB;
export const GB = 1024 * MB;

export function time(date: string): number {
  return new Date(date).getTime();
}

/** Already compressed files hardly shrink, text does. */
export function ratioOf(name: string): number {
  const spread = (hash(name) % 100) / 100;
  if (/\.(jpe?g|png|heic|mp4|mov|mkv|m4a|mp3|flac|zip|7z|msi|exe|woff2)$/i.test(name))
    return 0.96 + spread * 0.04;
  if (/\.(pdf|docx|xlsx|pptx|hwpx?)$/i.test(name)) return 0.78 + spread * 0.18;
  return 0.18 + spread * 0.25;
}

export function file(
  path: string,
  size: number,
  modified: string,
  more: Partial<Entry> = {},
): Entry {
  return { path, size: Math.round(size), modified: time(modified), ratio: ratioOf(path), ...more };
}

/** Photos and clips of one day as a camera would number them. */
export function photos(
  folder: string,
  options: { first: number; count: number; day: string; video?: number[] },
): Entry[] {
  const next = random(options.first);
  let at = time(`${options.day}T09:12:00`);
  return Array.from({ length: options.count }, (_, i) => {
    const number = String(options.first + i).padStart(4, "0");
    const video = options.video?.includes(i);
    const name = video ? `MOV_${number}.mp4` : `IMG_${number}.jpg`;
    at += (1 + next() * 14) * 60_000;
    const size = video ? (90 + next() * 240) * MB : (2.6 + next() * 3.9) * MB;
    return {
      path: `${folder}/${name}`,
      size: Math.round(size),
      modified: Math.round(at / 1000) * 1000,
      ratio: ratioOf(name),
    };
  });
}

/** A source tree with a few thousand files that looks grown, not generated. */
export function sourceTree(root: string): Entry[] {
  const next = random(7);
  const date = () => time("2026-02-01") + Math.floor(next() ** 0.4 * 280 * 86_400) * 1000;
  const entries: Entry[] = [];
  const add = (path: string, size: number, more: Partial<Entry> = {}) => {
    entries.push({
      path: `${root}/${path}`,
      size: Math.round(size),
      modified: date(),
      ratio: ratioOf(path),
      ...more,
    });
  };

  const areas = {
    core: [
      "arena",
      "buffer",
      "clock",
      "error",
      "event",
      "handle",
      "queue",
      "slab",
      "task",
      "timer",
    ],
    render: [
      "atlas",
      "batch",
      "camera",
      "color",
      "glyph",
      "layer",
      "mesh",
      "pass",
      "shader",
      "texture",
    ],
    layout: ["block", "flex", "fragment", "grid", "inline", "line", "margin", "measure", "table"],
    text: [
      "bidi",
      "cluster",
      "font",
      "hyphen",
      "kerning",
      "line_break",
      "script",
      "segment",
      "shape",
    ],
    net: ["cache", "cookie", "dns", "header", "http1", "http2", "proxy", "socket", "tls", "url"],
    platform: ["android", "clipboard", "cursor", "ios", "linux", "macos", "menu", "windows"],
    widgets: [
      "button",
      "calendar",
      "dialog",
      "drawer",
      "field",
      "list",
      "menu",
      "slider",
      "tabs",
      "toast",
    ],
  };
  const parts = [
    "builder",
    "cache",
    "context",
    "convert",
    "debug",
    "fmt",
    "impl",
    "iter",
    "macros",
    "mod",
    "ops",
    "parse",
    "pool",
    "raw",
    "ref",
    "state",
    "sync",
    "tests",
    "traits",
    "types",
    "utils",
    "visit",
  ];

  for (const [area, modules] of Object.entries(areas)) {
    add(`src/${area}/mod.rs`, 1.2 * KB + next() * 3 * KB);
    for (const module of modules) {
      const names = parts.filter(() => next() < 0.62);
      for (const name of names)
        add(`src/${area}/${module}/${name}.rs`, 400 + next() ** 3 * 90 * KB);
      for (const name of names.filter(() => next() < 0.35)) {
        for (const kind of ["basic", "edge_cases", "regressions"]) {
          add(`tests/${area}/${module}/${name}_${kind}.rs`, 700 + next() ** 2 * 24 * KB);
        }
      }
      add(`docs/${area}/${module}.md`, 900 + next() * 9 * KB);
      for (let i = 1; i <= 6 + next() * 22; i++) {
        const number = String(i).padStart(3, "0");
        add(`tests/fixtures/${area}/${module}_${number}.json`, 200 + next() ** 4 * 60 * KB);
      }
    }
  }
  for (const example of [
    "clock",
    "counter",
    "editor",
    "gallery",
    "hello",
    "music_player",
    "notes",
    "todo",
    "weather",
  ]) {
    add(`examples/${example}/Cargo.toml`, 320 + next() * 200);
    add(`examples/${example}/src/main.rs`, 1.5 * KB + next() * 14 * KB);
    if (next() < 0.6) add(`examples/${example}/screenshot.png`, 40 * KB + next() * 300 * KB);
  }
  for (const size of [16, 32, 48, 128, 256, 512])
    add(`assets/icon-${size}.png`, size * 38 + next() * KB);
  add("assets/logo.svg", 3.1 * KB);
  add("assets/fonts/Boat-Variable.woff2", 214 * KB);
  add("docs/architecture.pdf", 1.3 * MB);
  add("docs/latest.md", 0, { link: "render/layer.md" });
  add("scripts/release.sh", 2.4 * KB);
  add("scripts/bench.py", 5.8 * KB);
  add(".gitignore", 184);
  add(".editorconfig", 212);
  add("Cargo.lock", 88 * KB);
  add("Cargo.toml", 2.7 * KB);
  add("CHANGELOG.md", 61 * KB);
  add("CONTRIBUTING.md", 4.2 * KB);
  add("LICENSE", 1.07 * KB);
  add("Makefile", 1.9 * KB);
  add("README.md", 7.4 * KB);
  return entries;
}

/** One folder with as many files as asked for. */
export function readings(folder: string, count: number): Entry[] {
  const next = random(3);
  const start = time("2026-01-01T00:00:00Z");
  const entries: Entry[] = [];
  for (let i = 0; i < count; i++) {
    const at = start + Math.floor(i / 40) * 3_600_000;
    const day = new Date(at).toISOString();
    const station = String((i % 40) + 1).padStart(2, "0");
    entries.push({
      path: `${folder}/station-${station}_${day.slice(0, 10)}_${day.slice(11, 13)}00.csv`,
      size: Math.round(1800 + next() * 5200),
      modified: at + 3_600_000,
      ratio: 0.21 + next() * 0.1,
    });
  }
  return entries;
}
