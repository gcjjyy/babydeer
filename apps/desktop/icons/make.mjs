/**
 * Makes the icons of the program and of the files it opens from drawings.
 *
 *     node icons/make.mjs app              src-tauri/icons, which is in the repository
 *     node icons/make.mjs sfx              the icon of self-extracting archives, which is there, too
 *     node icons/make.mjs files <folder>   for installers: windows/zip.ico, macos/zip.icns,
 *                                          linux/scalable/mimetypes/application-x-egg.svg
 */
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { Resvg } from "@resvg/resvg-js";
import { APPLE_SIZES, icns, ico } from "./containers.mjs";
import { badge, smallBadge } from "./deer.mjs";

const here = import.meta.dirname;
const root = join(here, "../../..");
const WINDOWS_SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256];

function save(path, content) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, content);
}

/** @returns {import("./containers.mjs").Picture} */
function render(svg, size) {
  const image = new Resvg(svg, {
    fitTo: { mode: "width", value: size },
    font: { loadSystemFonts: false },
  }).render();
  // Colours come multiplied by alpha, but icons want them as they are.
  const rgba = Uint8Array.from(image.pixels);
  for (let i = 0; i < rgba.length; i += 4) {
    const alpha = rgba[i + 3];
    if (alpha === 0 || alpha === 255) continue;
    for (let c = i; c < i + 3; c++) rgba[c] = Math.min(255, Math.round((rgba[c] * 255) / alpha));
  }
  return { size, png: image.asPng(), rgba };
}

function app(folder) {
  const brand = (name) => readFileSync(join(root, "assets/brand", name), "utf8");
  const [large, small] = [brand("icon.svg"), brand("icon-small.svg")];
  const picture = (size) => render(size > 32 ? large : small, size);
  save(join(folder, "icon.ico"), ico(WINDOWS_SIZES.map(picture)));
  for (const [name, size] of [
    ["32x32.png", 32],
    ["128x128.png", 128],
    ["128x128@2x.png", 256],
    ["icon.png", 512],
  ]) {
    save(join(folder, name), picture(size).png);
  }
  // Icons on macOS keep a distance from their neighbours: 824 of 1024 pixels are used.
  const inset = large
    .replace(/<svg [^>]*>/, '$&<g transform="translate(512 512)scale(.92)translate(-512 -512)">')
    .replace("</svg>", "</g></svg>");
  const apple = APPLE_SIZES.map((size) => render(size > 32 ? inset : small, size));
  save(join(folder, "icon.icns"), icns(apple));
}

function files(folder) {
  const types = join(root, "crates/babydeer-platform/resources/types.json");
  for (const { icon, mime } of JSON.parse(readFileSync(types, "utf8"))) {
    const picture = (size) => render(size < 28 ? smallBadge(icon) : badge(icon), size);
    save(join(folder, `windows/${icon}.ico`), ico(WINDOWS_SIZES.map(picture)));
    const apple = APPLE_SIZES.filter((size) => size < 1024).map(picture);
    save(join(folder, `macos/${icon}.icns`), icns(apple));
    // Other types have an icon in the theme of the desktop, which people have chosen.
    if (!mime) continue;
    const name = `mimetypes/${mime.replace("/", "-")}.svg`;
    save(join(folder, "linux/scalable", name), badge(icon));
    for (const size of [16, 22, 24]) {
      save(join(folder, `linux/${size}x${size}`, name), smallBadge(icon));
    }
  }
}

/** Every self-extracting archive carries it along, so it has only the most useful sizes. */
function sfx(file) {
  const picture = (size) => render(size < 28 ? smallBadge("sfx") : badge("sfx"), size);
  save(file, ico([16, 24, 32, 48, 256].map(picture)));
}

const [what, folder] = process.argv.slice(2);
if (what === "app" && !folder) app(join(here, "../src-tauri/icons"));
else if (what === "sfx" && !folder) {
  sfx(join(root, "crates/babydeer-sfx/resources/program.ico"));
} else if (what === "files" && folder) files(folder);
else {
  console.error("usage: node icons/make.mjs app | sfx | files <folder>");
  process.exitCode = 2;
}
