/**
 * Builds the installers of a system: the command line program, everything that is made from
 * something else, and then the application with both.
 *
 *     node scripts/bundle.mjs [--target <target of Rust>] [-- <arguments for `tauri build`>]
 *
 * `universal-apple-darwin` stands for both architectures of macOS. The installers are in
 * `target/<target>/release/bundle` afterwards.
 */
import { execFileSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { join, relative } from "node:path";
import { parseArgs } from "node:util";
import { buildQuickLook } from "./quicklook.mjs";
import { writeCompletions, writeManuals } from "../../../scripts/release/documents.mjs";

const desktop = join(import.meta.dirname, "..");
const root = join(desktop, "../..");
const tauri = join(desktop, "src-tauri");
/** Everything in it is made here, and nothing of it is in the repository. */
const generated = join(tauri, "generated");
const binaries = join(tauri, "binaries");

/** What the installer for Windows calls our languages, or null if it does not speak them. */
const NSIS_LANGUAGES = {
  en: "English",
  ko: "Korean",
  ja: "Japanese",
  "zh-CN": "SimpChinese",
  "zh-TW": "TradChinese",
  de: "German",
  fr: "French",
  es: "Spanish",
  id: null,
  it: "Italian",
  pl: "Polish",
  "pt-BR": "PortugueseBR",
  ru: "Russian",
  tr: "Turkish",
  uk: "Ukrainian",
  vi: "Vietnamese",
};

const { values, positionals } = parseArgs({
  options: { target: { type: "string" } },
  allowPositionals: true,
});
const target =
  values.target ?? execFileSync("rustc", ["--print", "host-tuple"], { encoding: "utf8" }).trim();
const system = ["windows", "darwin"].find((name) => target.includes(name)) ?? "linux";
const suffix = system === "windows" ? ".exe" : "";

const run = (program, args, options = {}) =>
  execFileSync(program, args, { cwd: root, stdio: "inherit", ...options });
/** How the configuration of Tauri calls a file. */
const fromTauri = (path) => relative(tauri, path).replaceAll("\\", "/");
const texts = (language, namespace) =>
  JSON.parse(readFileSync(join(root, "locales", language, `${namespace}.json`), "utf8"));
/** English first. */
const languages = readdirSync(join(root, "locales"), { withFileTypes: true })
  .filter((entry) => entry.isDirectory())
  .map((entry) => entry.name)
  .sort((a, b) => Number(b === "en") - Number(a === "en") || (a < b ? -1 : 1));

/** Builds the command for one architecture and returns where it is. */
function buildCommand(triple) {
  const env = { ...process.env };
  // Otherwise it needs a library that a new Windows does not have.
  if (triple.endsWith("-msvc")) env.RUSTFLAGS = "-C target-feature=+crt-static";
  const packages = ["-p", "babydeer-cli"];
  if (system === "windows") packages.push("-p", "babydeer-explorer");
  run("cargo", ["build", "--release", "--locked", ...packages, "--target", triple], { env });
  const folder = process.env.CARGO_TARGET_DIR ?? join(root, "target");
  return join(folder, triple, "release", `babydeer${suffix}`);
}

/** Puts the command where Tauri and `scripts/release/collect.mjs` look for it. */
function placeCommand() {
  const place = (from, name) => {
    const to = join(binaries, name);
    copyFileSync(from, to);
    chmodSync(to, 0o755);
    return to;
  };
  if (system === "windows") {
    const command = buildCommand(target);
    const exe = place(command, "babydeer.exe");
    const dll = place(join(command, "../babydeer_explorer.dll"), "BabyDeerExplorer.dll");
    if (process.env.BABYDEER_THUMBPRINT) {
      for (const binary of [exe, dll]) {
        run("pwsh", ["-NoProfile", "-File", "scripts/release/certificate.ps1", binary]);
      }
    }
    return exe;
  }
  if (target !== "universal-apple-darwin") {
    return place(buildCommand(target), `babydeer-${target}`);
  }
  // Each half of the application is built with the one of its architecture.
  const halves = ["aarch64-apple-darwin", "x86_64-apple-darwin"].map((triple) =>
    place(buildCommand(triple), `babydeer-${triple}`),
  );
  const both = join(binaries, `babydeer-${target}`);
  run("lipo", ["-create", "-output", both, ...halves]);
  return both;
}

/** What software centres show. */
function metainfo() {
  const escape = (text) =>
    text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
  const manifest = readFileSync(join(root, "Cargo.toml"), "utf8");
  const version = /^\[workspace\.package\][^[]*?^version = "(.+?)"/ms.exec(manifest)[1];
  const all = (tag, namespace, key) =>
    languages
      .map((language) => {
        const attribute = language === "en" ? "" : ` xml:lang="${language}"`;
        return `<${tag}${attribute}>${escape(texts(language, namespace)[key])}</${tag}>`;
      })
      .join("\n  ");
  return `<?xml version="1.0" encoding="UTF-8"?>
<component type="desktop-application">
  <id>io.github.gcjjyy.babydeer</id>
  <metadata_license>CC0-1.0</metadata_license>
  <project_license>MIT</project_license>
  <developer id="io.github.gcjjyy">
    <name>Baby Deer contributors</name>
  </developer>
  ${all("name", "system", "program")}
  ${all("summary", "system", "summary")}
  <description>
  ${all("p", "desktop", "description")}
  </description>
  <launchable type="desktop-id">babydeer.desktop</launchable>
  <icon type="stock">babydeer-gui</icon>
  <url type="homepage">https://github.com/gcjjyy/babydeer</url>
  <provides>
    <binary>babydeer</binary>
    <binary>babydeer-gui</binary>
  </provides>
  <content_rating type="oars-1.1"/>
  <releases>
    <release version="${version}" date="${new Date().toISOString().slice(0, 10)}"/>
  </releases>
</component>
`;
}

/** The part of Tauri's configuration that names files made above. */
const overlays = {
  windows() {
    if (process.env.BABYDEER_THUMBPRINT)
      run("pwsh", ["-NoProfile", "-File", "scripts/release/explorer.ps1", target]);
    const unknown = languages.filter((name) => NSIS_LANGUAGES[name] === undefined);
    if (unknown.length > 0) throw new Error(`does the installer speak ${unknown.join(", ")}?`);
    return {
      resources: {
        ...(process.env.BABYDEER_THUMBPRINT
          ? {
              "binaries/BabyDeerExplorer.msix": "BabyDeerExplorer.msix",
              "icons/icon.png": "BabyDeerExplorer.png",
            }
          : {}),
        "binaries/babydeer.exe": "bin/babydeer.exe",
        "binaries/BabyDeerExplorer.dll": "BabyDeerExplorer.dll",
        ...filesOf(join(generated, "file-icons/windows"), "icons/"),
      },
      windows: {
        ...(process.env.BABYDEER_THUMBPRINT
          ? {
              certificateThumbprint: process.env.BABYDEER_THUMBPRINT,
              digestAlgorithm: "sha256",
              timestampUrl: "http://timestamp.digicert.com",
              tsp: true,
            }
          : {}),
        nsis: { languages: languages.map((name) => NSIS_LANGUAGES[name]).filter(Boolean) },
      },
    };
  },

  darwin() {
    const manuals = join(generated, "man");
    const completions = join(generated, "completions");
    writeManuals(babydeer, manuals);
    writeCompletions(babydeer, completions);
    const names = join(root, "crates/babydeer-platform/resources/macos");
    const folders = readdirSync(names).filter((name) => name.endsWith(".lproj"));
    const translated = folders.map((name) => filesOf(join(names, name), `${name}/`));
    const icons = filesOf(join(generated, "file-icons/macos"), "");
    const extension = buildQuickLook({ generated, target, babydeer, names });
    return {
      externalBin: ["binaries/babydeer"],
      resources: Object.assign(
        icons,
        filesOf(manuals, "man/"),
        filesOf(completions, "completions/"),
        ...translated,
      ),
      macOS: {
        files: { "PlugIns/BabyDeerPreview.appex": fromTauri(extension) },
        ...(process.env.APPLE_SIGNING_IDENTITY
          ? { signingIdentity: process.env.APPLE_SIGNING_IDENTITY }
          : {}),
      },
    };
  },

  linux() {
    writeFileSync(join(generated, "metainfo.xml"), metainfo());
    const shared = {
      "/usr/share/icons/hicolor": "generated/file-icons/linux",
      "/usr/share/mime/packages/babydeer.xml": fromTauri(
        join(root, "crates/babydeer-platform/resources/linux/babydeer.xml"),
      ),
      "/usr/share/metainfo/io.github.gcjjyy.babydeer.metainfo.xml": "generated/metainfo.xml",
    };
    const installed = {
      ...shared,
      "/usr/share/man/man1": "generated/man",
      "/usr/share/bash-completion/completions/babydeer": "generated/completions/babydeer.bash",
      "/usr/share/fish/vendor_completions.d/babydeer.fish": "generated/completions/babydeer.fish",
      "/usr/share/doc/babydeer/copyright": "licences.txt",
    };
    const zsh = "generated/completions/_babydeer";
    return {
      externalBin: ["binaries/babydeer"],
      linux: {
        deb: { files: { ...installed, "/usr/share/zsh/vendor-completions/_babydeer": zsh } },
        rpm: { files: { ...installed, "/usr/share/zsh/site-functions/_babydeer": zsh } },
        appimage: { files: shared },
      },
    };
  },
};

/** All files of a folder as resources below `to`. */
function filesOf(folder, to) {
  const files = readdirSync(folder).sort();
  return Object.fromEntries(files.map((name) => [fromTauri(join(folder, name)), `${to}${name}`]));
}

rmSync(generated, { recursive: true, force: true });
mkdirSync(generated, { recursive: true });
mkdirSync(binaries, { recursive: true });
const babydeer = placeCommand();
const node = (script, ...args) => run(process.execPath, [join(desktop, script), ...args]);
node("icons/make.mjs", "files", join(generated, "file-icons"));
node("scripts/licences.mjs", join(tauri, "licences.txt"));
if (system === "linux") {
  writeCompletions(babydeer, join(generated, "completions"));
  writeManuals(babydeer, join(generated, "man"));
}
const overlay = join(generated, "overlay.json");
writeFileSync(overlay, JSON.stringify({ bundle: overlays[system]() }, null, 2));

// Not through npx: on Windows that is a script for a shell, which Node does not start.
const cli = createRequire(join(desktop, "package.json")).resolve("@tauri-apps/cli/tauri.js");
const args = ["build", "--ci", "--target", target, "--config", overlay, ...positionals];
run(process.execPath, [cli, ...args], { cwd: desktop });
