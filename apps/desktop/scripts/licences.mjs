/**
 * Collects the licences of everything that ends up in the program: Rust crates, packages
 * of the interface, and code that was taken into this repository. All of them allow this
 * use, but most want their text to be passed on.
 *
 *     node scripts/licences.mjs <file> [cargo package]...
 *
 * Without packages, it looks at all programs of the workspace. Fails if something comes
 * without a licence we know, so that nothing gets in unnoticed.
 */
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

const app = join(import.meta.dirname, "..");
const root = join(app, "../..");

/** What we choose if there is a choice, best first. */
const PREFERRED = [
  "MIT-0",
  "MIT",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "ISC",
  "Zlib",
  "bzip2-1.0.6",
  "BSL-1.0",
  "0BSD",
  "CC0-1.0",
  "CDLA-Permissive-2.0",
  "Unlicense",
  "Unicode-3.0",
  "OFL-1.1",
  "MPL-2.0",
  "Apache-2.0",
];

/** Words by which the file of a licence is recognised if there are several. */
const FILE_OF = {
  MIT: /mit/i,
  "Apache-2.0": /apache/i,
  "BSD-3-Clause": /bsd|whatwg/i,
  "Unicode-3.0": /unicode/i,
  Zlib: /zlib/i,
  Unlicense: /unlicense/i,
  "BSL-1.0": /boost|bsl/i,
  "CC0-1.0": /cc0/i,
  "MPL-2.0": /mpl/i,
};

/** C libraries inside of crates, whose own licence says nothing about them. */
const INSIDE = {
  "zstd-sys": [{ name: "Zstandard", license: "BSD-3-Clause", file: "zstd/LICENSE" }],
};

/** Crates without the text of their licence, and those of the same authors that have it. */
const TEXT_WITH = {
  "alloc-stdlib": "alloc-no-stdlib",
  "clipboard-win": "error-code",
  selectors: "cssparser",
};

const MIT = (who) => `MIT License

Copyright (c) ${who}

Permission is hereby granted, free of charge, to any person obtaining a copy of this
software and associated documentation files (the "Software"), to deal in the Software
without restriction, including without limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons
to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED,
INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR
PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE
FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.`;

/**
 * The licences that apply, for an expression such as "(MIT OR Apache-2.0) AND
 * Unicode-3.0": the best one of each choice.
 */
function chosen(expression) {
  const parts = expression.replaceAll("/", " OR ").split(/\s+AND\s+/);
  return parts.map((part) => {
    const choice = part.replace(/[()]/g, "").split(/\s+OR\s+/);
    // "Apache-2.0 WITH LLVM-exception" only allows more.
    const known = choice.map((name) => name.replace(/\s+WITH .*/, "").trim());
    return PREFERRED.find((name) => known.includes(name)) ?? null;
  });
}

/** Text of a licence in the folder of a package. */
function textIn(folder, license, count) {
  const files = readdirSync(folder).filter((name) => /^(licen[cs]e|copying|unlicense)/i.test(name));
  const own = files.find((name) => FILE_OF[license]?.test(name));
  // Only one file, or one with everything in it.
  const all = files.find((name) => /^(licen[cs]e|copying)(\.(md|txt))?$/i.test(name));
  const file = own ?? all ?? (count === 1 && files.length === 1 ? files[0] : undefined);
  return file && readFileSync(join(folder, file), "utf8");
}

const problems = [];

function component({ name, version, license, folder, authors, url }) {
  const licenses = chosen(license ?? "");
  if (licenses.includes(null)) problems.push(`${name} ${version}: licence "${license}"`);
  const texts = new Set();
  for (const one of licenses) {
    let text = textIn(folder, one, licenses.length);
    if (!text && (one === "MIT" || one === "MIT-0")) {
      text = MIT(authors?.join(", ").replace(/ <[^>]*>/g, "") || `the authors of ${name}`);
    }
    if (text) texts.add(clean(text));
    else problems.push(`${name} ${version}: no text for ${one} in ${folder}`);
  }
  return { name: `${name} ${version}`, license: licenses.join(" and "), url, texts: [...texts] };
}

function clean(text) {
  const lines = text.replaceAll("\r\n", "\n").replaceAll("\f", "").split("\n");
  return lines
    .map((line) => line.trimEnd())
    .join("\n")
    .replace(/^\n+|\n+$/g, "");
}

/** Crates that are linked into the programs, on any system. */
function crates(programs) {
  const arguments_ = ["metadata", "--format-version", "1", "--locked"];
  const options = { cwd: root, encoding: "utf8", maxBuffer: 1 << 28 };
  const { packages, resolve, workspace_members } = JSON.parse(
    execFileSync("cargo", arguments_, options),
  );
  const packageOf = new Map(packages.map((p) => [p.id, p]));
  const nodeOf = new Map(resolve.nodes.map((node) => [node.id, node]));
  const own = new Set(workspace_members);
  const wanted = programs.length
    ? packages.filter((p) => own.has(p.id) && programs.includes(p.name))
    : packages.filter((p) => own.has(p.id));
  const missing = programs.filter((name) => !wanted.some((p) => p.name === name));
  if (missing.length) throw new Error(`not in the workspace: ${missing.join(", ")}`);

  const seen = new Set();
  const next = wanted.map((p) => p.id);
  while (next.length) {
    const id = next.pop();
    if (seen.has(id)) continue;
    // These run while the program is built and are not part of it.
    if (packageOf.get(id).targets.some((target) => target.kind.includes("proc-macro"))) continue;
    seen.add(id);
    for (const { pkg, dep_kinds } of nodeOf.get(id).deps) {
      if (dep_kinds.some(({ kind }) => kind === null)) next.push(pkg);
    }
  }
  return [...seen]
    .filter((id) => !own.has(id))
    .flatMap((id) => {
      const p = packageOf.get(id);
      const sibling = packages.find(({ name }) => name === TEXT_WITH[p.name]);
      const folder = dirname((sibling ?? p).manifest_path);
      const inside = (INSIDE[p.name] ?? []).map(({ name, license, file }) => ({
        name,
        license,
        url: p.repository,
        texts: [clean(readFileSync(join(folder, file), "utf8"))],
      }));
      return [component({ ...p, folder, url: p.repository ?? p.homepage }), ...inside];
    });
}

/** Packages of the interface that are not only needed to build it. */
function scripts() {
  const lock = JSON.parse(readFileSync(join(app, "package-lock.json"), "utf8"));
  return Object.entries(lock.packages)
    .filter(([path, { dev, optional }]) => path && !dev && !optional)
    .map(([path]) => {
      const folder = join(app, path);
      const p = JSON.parse(readFileSync(join(folder, "package.json"), "utf8"));
      const url = typeof p.repository === "string" ? p.repository : p.repository?.url;
      const authors = p.author && [typeof p.author === "string" ? p.author : p.author.name];
      return component({ ...p, folder, authors, url: url?.replace(/^git\+|\.git$/g, "") });
    });
}

function write(components) {
  // Many crates have the same authors and so the same text, which is printed once.
  const groups = new Map();
  const compare = (a, b) => a.name.localeCompare(b.name, "en", { sensitivity: "base" });
  for (const one of components.toSorted(compare)) {
    const key = one.texts.join("\n\n");
    groups.set(key, [...(groups.get(key) ?? []), one]);
  }
  const line = "=".repeat(78);
  const sections = [...groups].map(([text, members]) => {
    const heads = members.map(({ name, license, url }) =>
      [name, license, url].filter(Boolean).join("  |  "),
    );
    return `${line}\n${heads.join("\n")}\n${"-".repeat(78)}\n\n${text}\n`;
  });
  const notices = join(root, "THIRD-PARTY-NOTICES.md");
  return [
    `Baby Deer\n\n${clean(readFileSync(join(root, "LICENSE"), "utf8"))}\n`,
    ...(existsSync(notices) ? [`${line}\n${clean(readFileSync(notices, "utf8"))}\n`] : []),
    `${line}\nThe Rust standard library  |  MIT  |  https://github.com/rust-lang/rust\n` +
      `${"-".repeat(78)}\n\n${MIT("The Rust Project Contributors")}\n`,
    ...sections,
  ].join("\n");
}

const [file, ...programs] = process.argv.slice(2);
if (!file) {
  console.error("usage: node scripts/licences.mjs <file> [cargo package]...");
  process.exit(2);
}
const components = [...crates(programs), ...scripts()];
if (problems.length) {
  console.error(problems.join("\n"));
  process.exit(1);
}
mkdirSync(dirname(file), { recursive: true });
writeFileSync(file, write(components));
console.log(`${components.length} components in ${file}`);
