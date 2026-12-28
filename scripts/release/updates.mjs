// Run after all platform installation tests. Only this step sees the updater key.
import { execFileSync } from "node:child_process";
import { readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";

const root = join(import.meta.dirname, "../..");
const cli = createRequire(join(root, "apps/desktop/package.json")).resolve("@tauri-apps/cli/tauri.js");
const manifest = readFileSync(join(root, "Cargo.toml"), "utf8");
const version = /^\[workspace\.package\][^[]*?^version = "(.+?)"/ms.exec(manifest)[1];
const dir = resolve(process.argv[2]);
const platforms = {};
const url = `https://github.com/gcjjyy/babydeer/releases/download/v${version}/`;
const config = JSON.parse(readFileSync(join(root, "apps/desktop/src-tauri/tauri.conf.json"), "utf8"));

// Catch an accidental change of signing key before uploading a release. The
// app separately verifies the entire signature and signed version on download.
function signingInfo(encoded) {
  const [, body, comment] = Buffer.from(encoded, "base64").toString("utf8").split(/\r?\n/);
  const id = Buffer.from(body, "base64").subarray(2, 10);
  if (id.length !== 8) throw new Error("Missing Minisign key ID");
  return { id, comment };
}

const expected = signingInfo(config.plugins.updater.pubkey);

function sign(file) {
  const path = join(dir, file);
  execFileSync(process.execPath, [cli, "signer", "sign", "--app-version", version, path], {
    stdio: ["ignore", "ignore", "inherit"],
  });
  const signature = readFileSync(path + ".sig", "utf8").trim();
  const { id, comment } = signingInfo(signature);
  if (!id.equals(expected.id)) throw new Error("Signer does not match BabyDeer's updater public key");
  if (!comment?.split("\t").includes(`version:${version}`)) {
    throw new Error(`Missing signed version for ${file}`);
  }
  unlinkSync(path + ".sig");
  return { url: url + file, signature };
}

const mac = sign(`BabyDeer_${version}_universal.app.tar.gz`);
for (const [arch, win, deb, app] of [
  ["x86_64", "x64", "amd64", "amd64"],
  ["aarch64", "arm64", "arm64", "aarch64"],
]) {
  platforms[`darwin-${arch}`] = mac;
  platforms[`windows-${arch}`] = sign(`BabyDeer_${version}_${win}-setup.exe`);
  platforms[`linux-${arch}-deb`] = sign(`babydeer_${version}_${deb}.deb`);
  platforms[`linux-${arch}-rpm`] = sign(`babydeer-${version}-1.${arch}.rpm`);
  platforms[`linux-${arch}-appimage`] = sign(`babydeer_${version}_${app}.AppImage`);
}
writeFileSync(join(dir, "latest.json"), JSON.stringify({ version, platforms }, null, 2) + "\n");
