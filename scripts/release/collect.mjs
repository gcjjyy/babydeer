// Puts the files of one system together that are published: the installers, and the command
// line program on its own, packed by itself.
//
//   node scripts/release/collect.mjs <name of the system> <target of Rust> <folder>
import { execFileSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { writeCompletions, writeManuals } from "./documents.mjs";

const root = join(import.meta.dirname, "../..");
const desktop = join(root, "apps/desktop");

/** The folders of the bundler that hold something to be published on each system. */
const BUNDLES = {
  windows: { nsis: /-setup\.exe$/ },
  macos: { dmg: /\.dmg$/ },
  linux: { deb: /\.deb$/, rpm: /\.rpm$/, appimage: /\.AppImage$/ },
};

const [name, target, out] = process.argv.slice(2);
if (!out) throw new Error("usage: collect.mjs <name of the system> <target of Rust> <folder>");
const system = name.split("-")[0];
mkdirSync(out, { recursive: true });

for (const [folder, wanted] of Object.entries(BUNDLES[system])) {
  const path = join(root, "target", target, "release/bundle", folder);
  const found = readdirSync(path).filter((file) => wanted.test(file));
  if (found.length !== 1) throw new Error(`expected one file in ${path}, found ${found.length}`);
  copyFileSync(join(path, found[0]), join(out, found[0].replace(/^Baby[ ._-]?Deer_/, "BabyDeer_")));
}

const manifest = readFileSync(join(root, "Cargo.toml"), "utf8");
const version = /^\[workspace\.package\][^[]*?^version = "(.+?)"/ms.exec(manifest)[1];
if (system === "macos") {
  const folder = join(root, "target", target, "release/bundle/macos");
  execFileSync("tar", ["-czf", join(out, `BabyDeer_${version}_universal.app.tar.gz`), "-C", folder, "Baby Deer.app"], { env: { ...process.env, COPYFILE_DISABLE: "1" } });
}
const suffix = system === "windows" ? ".exe" : "";
const binaries = join(desktop, "src-tauri/binaries");
const program = [
  join(binaries, `babydeer-${target}${suffix}`),
  join(binaries, `babydeer${suffix}`),
].find(existsSync);
if (!program) throw new Error(`the command line program is not in ${binaries}`);

const folder = join(mkdtempSync(join(tmpdir(), "babydeer-")), `babydeer-${version}`);
mkdirSync(folder);
const babydeer = join(folder, `babydeer${suffix}`);
copyFileSync(program, babydeer);
chmodSync(babydeer, 0o755);
copyFileSync(join(root, "LICENSE"), join(folder, "LICENSE.txt"));
copyFileSync(join(root, "docs/CLI.md"), join(folder, "CLI.md"));
execFileSync(process.execPath, [
  join(desktop, "scripts/licences.mjs"),
  join(folder, "LICENSES-OF-LIBRARIES.txt"),
  "babydeer-cli",
]);
writeCompletions(babydeer, join(folder, "completions"));
if (system !== "windows") writeManuals(babydeer, join(folder, "man"));

const archive = join(out, `babydeer-${version}-${name}.${system === "linux" ? "tar.gz" : "zip"}`);
execFileSync(babydeer, ["create", archive, folder], { stdio: "inherit" });
execFileSync(babydeer, ["test", archive], { stdio: "inherit" });

console.log(
  readdirSync(out)
    .map((file) => basename(file))
    .join("\n"),
);
