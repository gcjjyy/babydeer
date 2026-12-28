// What the command line program can write about itself, for packages.
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const SHELLS = {
  bash: "babydeer.bash",
  zsh: "_babydeer",
  fish: "babydeer.fish",
  powershell: "babydeer.ps1",
};

/** Write what completes a command in each shell. */
export function writeCompletions(babydeer, folder) {
  mkdirSync(folder, { recursive: true });
  for (const [shell, file] of Object.entries(SHELLS)) {
    writeFileSync(join(folder, file), execFileSync(babydeer, ["completions", shell]));
  }
}

/** Write a manual page about the program and one about each command. */
export function writeManuals(babydeer, folder) {
  mkdirSync(folder, { recursive: true });
  const page = (name, args) =>
    writeFileSync(join(folder, `${name}.1`), execFileSync(babydeer, ["help", "--man", ...args]));
  page("babydeer", []);
  const { commands } = JSON.parse(execFileSync(babydeer, ["schema"], { encoding: "utf8" }));
  for (const { name } of commands) page(`babydeer-${name}`, [name]);
}
