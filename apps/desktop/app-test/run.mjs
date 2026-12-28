/**
 * Uses the real application like somebody who has just installed it: in its own web view,
 * with real archives, driven from outside. Only on Linux, where the web view can be driven.
 *
 *     bash app-test/run.sh <babydeer-gui> <babydeer> [folder for pictures]
 */
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { until, Window } from "./webdriver.mjs";

const [gui, babydeer, pictures = join(tmpdir(), "babydeer-pictures")] = process.argv
  .slice(2)
  .map((path) => resolve(path));
mkdirSync(pictures, { recursive: true });

const work = mkdtempSync(join(tmpdir(), "babydeer-app-"));
const PASSWORD = "네 등불 under 1 bridge";

// Something to look at: names as people have them, a picture, folders.
const files = join(work, "봄 여행");
mkdirSync(join(files, "Photos"), { recursive: true });
writeFileSync(join(files, "읽어 보세요.txt"), "안녕하세요\n".repeat(40));
writeFileSync(join(files, "list & notes.csv"), "name,size\nBaby Deer,1\n");
for (const name of ["house.png", "집.png"]) {
  copyFileSync(
    join(import.meta.dirname, "../src-tauri/icons/icon.png"),
    join(files, "Photos", name),
  );
}
const zip = join(work, "봄 여행.zip");
execFileSync(babydeer, ["create", zip, files], { stdio: "inherit" });

/** Its own settings, so that one trial does not depend on another. */
const place = (name, settings) => {
  const folder = join(work, name);
  mkdirSync(join(folder, "config"), { recursive: true });
  if (settings) writeFileSync(join(folder, "config.json"), JSON.stringify(settings));
  return { BABYDEER_CONFIG_DIR: folder };
};

let failures = 0;

async function trial(name, action) {
  if (process.env.ONLY && !name.includes(process.env.ONLY)) return;
  try {
    await action();
    console.log(`ok      ${name}`);
  } catch (error) {
    failures += 1;
    console.log(`FAILED  ${name}\n        ${error.message}`);
  }
}

async function use(args, environment, action) {
  const window = await Window.start(gui, args, environment);
  try {
    await action(window);
  } catch (error) {
    await window.picture(join(pictures, `failed-${Date.now()}.png`)).catch(() => {});
    throw error;
  } finally {
    await window.close();
  }
}

const same = (folder) => {
  const wanted = join(folder, "봄 여행", "Photos", "집.png");
  return (
    existsSync(wanted) && readFileSync(wanted).equals(readFileSync(join(files, "Photos/집.png")))
  );
};

/** One second of a tone. */
function wave(rate) {
  const header = Buffer.alloc(44);
  header.write("RIFF", 0);
  header.writeUInt32LE(36 + rate, 4);
  header.write("WAVEfmt ", 8);
  header.writeUInt32LE(16, 16);
  header.writeUInt16LE(1, 20);
  header.writeUInt16LE(1, 22);
  header.writeUInt32LE(rate, 24);
  header.writeUInt32LE(rate, 28);
  header.writeUInt16LE(1, 32);
  header.writeUInt16LE(8, 34);
  header.write("data", 36);
  header.writeUInt32LE(rate, 40);
  const tone = Uint8Array.from({ length: rate }, (_, i) => 128 + 60 * Math.sin(i / 3));
  return Buffer.concat([header, tone]);
}

/** What another program gets if it pastes: the address of the first file. */
const READ_CLIPBOARD = `
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, Gtk
print(Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).wait_for_uris()[0])`;

/** The windows on the screen. */
function windows() {
  // It fails if there is none.
  const { stdout } = spawnSync("xdotool", ["search", "--onlyvisible", "--name", "."]);
  return stdout.toString().split("\n").filter(Boolean);
}

function title(id) {
  return spawnSync("xdotool", ["getwindowname", id]).stdout.toString().trim();
}

// Alt+F4 goes to the active window, which may still belong to the last trial.
async function requestClose(name) {
  let id;
  await until(`the window for ${name}`, () => {
    id = windows().find((candidate) => title(candidate).includes(name));
    return !!id;
  });
  execFileSync("xdotool", ["windowactivate", "--sync", id], { timeout: 5000 });
  if (execFileSync("xdotool", ["getactivewindow"]).toString().trim() !== id)
    throw new Error(`the window for ${name} did not get focus`);
  execFileSync("xdotool", ["key", "--clearmodifiers", "alt+F4"]);
}

const ENTER = "\uE007";

await trial("the first start asks six questions", async () => {
  // Nobody is asked about the menu of a file manager if there is none.
  const programs = join(work, "programs");
  mkdirSync(programs);
  writeFileSync(join(programs, "thunar"), "#!/bin/sh\n", { mode: 0o755 });
  const environment = { ...place("first"), PATH: `${programs}:${process.env.PATH}` };
  await use([], environment, async (window) => {
    await window.read("Which language do you want to use?");
    await window.picture(join(pictures, "setup-language.png"));
    for (const [question, answer] of [
      ["Which language do you want to use?", "English"],
      ["Which files should open with Baby Deer?", "None for now"],
      ["What should a double click do?", "Show what is inside"],
      ["Do you want Baby Deer in the right-click menu?", "No"],
      ["How do you usually want to compress?", "7z"],
      ["Do you also use a terminal or an AI assistant?", "No"],
    ]) {
      await window.read(question);
      await window.click("label", answer);
    }
    await window.read("Is everything right?");
    await window.picture(join(pictures, "setup-summary.png"));
    await window.click("button", "Set up Baby Deer");
    await window.read("Your answers are saved");
    await window.picture(join(pictures, "setup-done.png"));
    await window.click("button", "Start", { exact: true });
    await window.find("button", "Open archive");
    await window.picture(join(pictures, "start.png"));
  });
  const settings = JSON.parse(readFileSync(join(environment.BABYDEER_CONFIG_DIR, "config.json")));
  if (!settings.setupDone || settings.create.format !== "7z") {
    throw new Error(`saved: ${JSON.stringify(settings)}`);
  }
});

await trial("an archive is opened, looked at and extracted", async () => {
  await use([zip], place("open", { setupDone: true, language: "en" }), async (window) => {
    await window.find("[role=row]", "list & notes.csv");
    await window.click("[role=row]", "읽어 보세요.txt");
    await window.read("안녕하세요");
    await window.picture(join(pictures, "archive.png"));
    await window.click("[role=row]", "Photos");
    await window.press(ENTER);
    await window.click("[role=row]", "집.png");
    const picture = "return document.querySelector('.picture img')?.naturalWidth ?? 0";
    await until("the picture", async () => (await window.run(picture)) > 0);
    await window.picture(join(pictures, "picture.png"));
    await window.click("label", "Pictures");
    const all = "return [...document.querySelectorAll('img')].map((i) => i.naturalWidth)";
    await until("the small pictures", async () => {
      const widths = await window.run(all);
      // Two in the list, and the large one beside it.
      return widths.length >= 3 && widths.every((width) => width > 0);
    });
    await window.picture(join(pictures, "pictures.png"));
    await window.click("label", "List");
    await window.click("[role=row]", "집.png");
    await window.press("\uE00C");
    await window.click("button", "Extract all");
    // The files are still where they were packed.
    await window.read("already exists here");
    await window.picture(join(pictures, "question.png"));
    await window.click("label", "Do the same for all other files");
    await window.click("button", "Keep both");
    await window.read("Extracted 4 files");
    await window.picture(join(pictures, "extracted.png"));
  });
  const photos = readdirSync(join(files, "Photos"));
  if (photos.length !== 4) throw new Error(`photos: ${photos.join(", ")}`);
});

await trial("a sound in an archive is played", async () => {
  const sound = join(work, "bell.wav");
  writeFileSync(sound, wave(8000));
  const archive = join(work, "bell.zip");
  execFileSync(babydeer, ["create", archive, sound], { stdio: "inherit" });
  await use([archive], place("sound", { setupDone: true, language: "en" }), async (window) => {
    await window.click("[role=row]", "bell.wav");
    const seconds = "return document.querySelector('audio')?.duration ?? 0";
    await until("the sound", async () => (await window.run(seconds)) === 1);
    await window.picture(join(pictures, "sound.png"));
  });
});

const secret = join(work, "봄 여행.7z");

await trial("a 7z with a password is created", async () => {
  const environment = place("create", { setupDone: true, language: "en" });
  await use(["--shell-verb", "compress", files], environment, async (window) => {
    await window.click("label", "7z");
    await window.type("input[type=password]", "Password", PASSWORD);
    await window.find("label:has(input:checked)", "Hide the file names, too");
    await window.picture(join(pictures, "create.png"));
    await window.click("button", "Compress", { exact: true });
    await window.read("Compressed 8 files");
    await window.picture(join(pictures, "created.png"));
  });
  execFileSync(babydeer, ["test", secret, "--password-env", "SECRET"], {
    env: { ...process.env, SECRET: PASSWORD },
    stdio: "inherit",
  });
});

await trial("it opens again, but only with the password", async () => {
  const environment = place("secret", { setupDone: true, language: "ko", theme: "dark" });
  await use([secret], environment, async (window) => {
    await window.type("input[type=password]", null, "wrong");
    await window.press(ENTER);
    await window.read("암호가 맞지 않아요");
    await window.picture(join(pictures, "password-dark-ko.png"));
    await window.run("document.querySelector('input[type=password]').select()");
    await window.type("input[type=password]", null, PASSWORD);
    await window.press(ENTER);
    await window.find("[role=row]", "읽어 보세요.txt");
    await window.picture(join(pictures, "archive-dark-ko.png"));
  });
});

await trial("the menu of the file manager extracts in a small window", async () => {
  const folder = join(work, "menu");
  mkdirSync(folder);
  copyFileSync(zip, join(folder, "a.zip"));
  const environment = place("task", { setupDone: true, language: "en" });
  const window = await Window.start(
    gui,
    ["--shell-verb", "extract-here", join(folder, "a.zip")],
    environment,
  );
  await window.picture(join(pictures, "task.png")).catch(() => {});
  await until("the files", () => same(folder));
  await window.close();
});

await trial("a second start opens a window of the first", async () => {
  // Without the driver, which gets confused by windows it has not asked for.
  const env = { ...process.env, ...place("second", { setupDone: true, language: "en" }) };
  const other = join(work, "other.zip");
  copyFileSync(zip, other);
  const first = spawn(gui, [zip], { env, stdio: "ignore" });
  const open = (name) => until(name, () => windows().some((id) => title(id).includes(name)));
  try {
    await open("봄 여행.zip");
    // Files that come right after one another would be one selection.
    await sleep(1000);
    // It ends at once, because the first one takes over.
    execFileSync(gui, ["other.zip"], { cwd: work, env, timeout: 20_000, stdio: "ignore" });
    await open("other.zip");
    await open("봄 여행.zip");
    // With other settings, it is another program.
    const env3 = { ...env, ...place("third", { setupDone: true, language: "en" }) };
    const third = join(work, "third.zip");
    copyFileSync(zip, third);
    const alone = spawn(gui, [third], { env: env3, stdio: "ignore" });
    try {
      await open("third.zip");
      if (alone.exitCode !== null) throw new Error("the third start did not stay");
    } finally {
      alone.kill();
    }
  } finally {
    first.kill();
  }
});

await trial("closing during a job asks first", async () => {
  const environment = place("busy", { setupDone: true, language: "en" });
  // Hard work, but not impossible: this way it takes a while.
  const large = join(work, "large.txt");
  writeFileSync(large, randomBytes(120_000_000).toString("base64"));
  await use(["--shell-verb", "compress", large], environment, async (window) => {
    await window.click("label", "7z");
    await window.click("button", "Smallest", { exact: true });
    await window.click("button", "Compress", { exact: true });
    // The bar appears before the native job starts. Its first progress report
    // also puts the output name in the title of the window we need to close.
    await until("compression to begin", () =>
      window.run(
        'return Number(document.querySelector("[role=progressbar]")?.getAttribute("aria-valuenow")) > 0',
      ),
    );
    await requestClose("large.7z");
    await window.find("[role=dialog]");
    await window.picture(join(pictures, "close.png"));
    await window.click("button", "Stop and close");
    await until("the end", () => windows().length === 0);
  });
  const left = readdirSync(work).filter((name) => name.startsWith("large") && name !== "large.txt");
  if (left.length > 0) throw new Error(`left behind: ${left.join(", ")}`);
});

await trial("a question waits while other files are extracted", async () => {
  const folder = join(work, "question");
  mkdirSync(folder);
  const names = ["a.txt", "1.bin", "2.bin", "3.bin", "4.bin"];
  for (const name of names) {
    writeFileSync(join(folder, name), name === "a.txt" ? "packed" : randomBytes(40_000_000));
  }
  const archive = join(folder, "large.zip");
  execFileSync(babydeer, ["create", archive, ...names.map((name) => join(folder, name))], {
    stdio: "inherit",
  });
  for (const name of names.slice(1)) rmSync(join(folder, name));
  writeFileSync(join(folder, "a.txt"), "here before");
  const extract = { folder: "never" };
  const environment = place("question", { setupDone: true, language: "en", extract });
  await use([archive], environment, async (window) => {
    await window.click("button", "Extract all");
    await window.read("a.txt already exists here");
    // The others are finished by then.
    await sleep(3000);
    await window.click("button", "Replace");
    await window.read("Extracted 5 files");
  });
  if (readFileSync(join(folder, "a.txt"), "utf8") !== "packed") throw new Error("not replaced");
});

await trial("what another program has changed is not lost", async () => {
  const applications = join(process.env.HOME, ".local/share/applications");
  const opened = join(work, "opened");
  const editor = join(work, "editor");
  writeFileSync(editor, `#!/bin/sh\necho changed > "$1"\necho done > '${opened}'\n`, {
    mode: 0o755,
  });
  mkdirSync(applications, { recursive: true });
  mkdirSync(join(process.env.HOME, ".config"), { recursive: true });
  writeFileSync(
    join(applications, "editor.desktop"),
    `[Desktop Entry]\nType=Application\nName=Editor\nExec=${editor} %f\nMimeType=text/plain;\n`,
  );
  writeFileSync(
    join(process.env.HOME, ".config/mimeapps.list"),
    "[Default Applications]\ntext/plain=editor.desktop\n",
  );
  const note = join(work, "note.txt");
  writeFileSync(note, "original");
  const archive = join(work, "note.zip");
  execFileSync(babydeer, ["create", archive, note], { stdio: "inherit" });
  const environment = place("changed", { setupDone: true, language: "en" });
  await use([archive], environment, async (window) => {
    await window.click("[role=row]", "note.txt");
    await window.press(ENTER);
    await until("the other program", () => existsSync(opened));
    await requestClose("note.zip");
    await window.find("[role=dialog]");
    await window.picture(join(pictures, "changed.png"));
    await window.click("[role=dialog] button", "Save in the archive");
    await until("the end", () => windows().length === 0);
  });
  const text = execFileSync(babydeer, ["cat", archive, "note.txt"]).toString();
  if (text !== "changed\n") throw new Error(`in the archive: ${text}`);
});

await trial("files are copied for other programs", async () => {
  const environment = place("copy", { setupDone: true, language: "en" });
  await use([zip], environment, async (window) => {
    await window.click("[role=row]", "읽어 보세요.txt");
    await window.press("\uE009", "c");
    const copied = () =>
      execFileSync("python3", ["-c", READ_CLIPBOARD], { stdio: ["ignore", "pipe", "ignore"] });
    let file = null;
    await until("the clipboard", () => {
      try {
        file = new URL(copied().toString().trim());
      } catch {
        return false;
      }
      return file.protocol === "file:";
    });
    if (!readFileSync(file).equals(readFileSync(join(files, "읽어 보세요.txt")))) {
      throw new Error(`other content: ${file}`);
    }
  });
});

console.log(failures ? `${failures} trials failed` : `everything works; pictures in ${pictures}`);
process.exitCode = failures ? 1 : 0;
