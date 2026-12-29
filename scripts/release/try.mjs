// Installs the packages of a release on a machine that is thrown away afterwards, and uses
// them as somebody would who has just downloaded them.
//
//   node scripts/release/try.mjs <folder with the packages> [folder for pictures and logs]
//
// It changes file types, menus and PATH of the user who runs it, so it refuses to run
// anywhere but on a machine of a CI service.
import { execFileSync, spawn, spawnSync } from "node:child_process";
import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

if (!process.env.CI) throw new Error("This installs programs and changes file types. Only for CI.");

const packages = resolve(process.argv[2] ?? "dist");
const results = resolve(process.argv[3] ?? "try-results");
mkdirSync(results, { recursive: true });

const system = process.platform;
let failures = 0;

/** Run a step and go on after a failure, so that one run tells everything. */
async function step(name, action) {
  console.log(`::group::${name}`);
  try {
    await action();
    console.log(`ok: ${name}`);
  } catch (error) {
    failures += 1;
    console.log(`::error title=${name}::${String(error.message).replaceAll("\n", "%0A")}`);
  }
  console.log("::endgroup::");
}

function run(program, args, options = {}) {
  console.log(`> ${program} ${args.join(" ")}`);
  const { status, signal, error, stdout, stderr } = spawnSync(program, args, {
    encoding: "utf8",
    maxBuffer: 1 << 26,
    timeout: 300_000,
    ...options,
  });
  if (stdout) console.log(stdout.slice(0, 4000));
  if (stderr) console.log(stderr.slice(0, 4000));
  if (error) throw error;
  if (status !== 0) throw new Error(`${program} ended with ${signal ?? status}\n${stderr ?? ""}`);
  return stdout;
}

const powershell = (script) =>
  run("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", script]);

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

function only(pattern) {
  const found = readdirSync(packages).filter((name) => pattern.test(name));
  assert(
    found.length === 1,
    `expected one file like ${pattern}, found: ${found.join(", ") || "none"}`,
  );
  return join(packages, found[0]);
}

async function until(what, condition, seconds = 60) {
  for (let i = 0; i < seconds * 2; i += 1) {
    if (await condition()) return;
    await sleep(500);
  }
  throw new Error(`waited ${seconds} seconds for ${what}`);
}

/** A picture of the whole screen, to be looked at by a person. */
function picture(name) {
  const file = join(results, `${name}.png`);
  if (system === "win32") {
    powershell(`
      Add-Type -AssemblyName System.Windows.Forms, System.Drawing
      $screen = [System.Windows.Forms.SystemInformation]::VirtualScreen
      $image = New-Object System.Drawing.Bitmap $screen.Width, $screen.Height
      [System.Drawing.Graphics]::FromImage($image).CopyFromScreen($screen.Location, [System.Drawing.Point]::Empty, $screen.Size)
      $image.Save('${file}')`);
  } else if (system === "darwin") {
    run("screencapture", ["-x", file]);
  } else {
    run("import", ["-window", "root", file]);
  }
}

/** Titles of all windows. */
function windows() {
  if (system === "win32") {
    return powershell(
      "Get-Process | Where-Object MainWindowTitle | ForEach-Object MainWindowTitle",
    );
  }
  if (system === "darwin") {
    return run("osascript", [
      "-e",
      'tell application "System Events" to get name of windows of (processes whose background only is false)',
    ]);
  }
  // It fails if there is no window.
  const xdotool = (...args) => spawnSync("xdotool", args, { encoding: "utf8" }).stdout;
  const ids = xdotool("search", "--onlyvisible", "--name", ".").split("\n").filter(Boolean);
  return ids.map((id) => xdotool("getwindowname", id)).join("");
}

// What the archives are made of: names as people have them, one large file, many small ones.
const work = mkdtempSync(join(tmpdir(), "babydeer-try-"));
const tree = join(work, "사진과 문서");
mkdirSync(join(tree, "빈 폴더"), { recursive: true });
mkdirSync(join(tree, "여행 2024"));
writeFileSync(join(tree, "읽어 보세요.txt"), "안녕하세요\n".repeat(50));
writeFileSync(join(tree, "Übersicht & café.md"), "# Résumé\n");
writeFileSync(join(tree, "여행 2024", "big.bin"), Buffer.alloc(20_000_000, "BabyDeer "));
for (let i = 0; i < 200; i += 1) writeFileSync(join(tree, "여행 2024", `${i}.txt`), `${i}\n`);
// For programs that only know the characters of the system's old code page.
const simple = join(work, "photos & texts");
mkdirSync(join(simple, "2024"), { recursive: true });
writeFileSync(join(simple, "read me.txt"), "hello\n".repeat(500));
writeFileSync(join(simple, "2024", "empty.txt"), "");
writeFileSync(join(simple, "2024", "big.bin"), Buffer.alloc(3_000_000, "BabyDeer "));

/** Every file below a folder with its content. */
function contents(folder, prefix = "") {
  return readdirSync(folder, { withFileTypes: true })
    .flatMap((entry) => {
      const path = `${prefix}${entry.name.normalize("NFC")}`;
      const full = join(folder, entry.name);
      return entry.isDirectory()
        ? [[`${path}/`, ""], ...contents(full, `${path}/`)]
        : [[path, readFileSync(full, "base64")]];
    })
    .sort(([a], [b]) => (a < b ? -1 : 1));
}

/** Compare what came out with what went in, on request without the folders. */
function assertSame(folder, matters = () => true, source = tree) {
  const found = new Map(contents(folder).filter(matters));
  const expected = new Map(contents(source).filter(matters));
  const missing = [...expected.keys()].filter((name) => !found.has(name));
  const added = [...found.keys()].filter((name) => !expected.has(name));
  const changed = [...expected.keys()].filter(
    (name) => found.has(name) && found.get(name) !== expected.get(name),
  );
  const names = (list) => `${list.length} (${list.slice(0, 5).join(", ")})`;
  assert(
    missing.length + added.length + changed.length === 0,
    `missing: ${names(missing)}, not expected: ${names(added)}, changed: ${names(changed)}`,
  );
}

/** Create, look at, test and extract archives of the most important formats. */
async function useCommand(babydeer) {
  await step("the command tells its version", () => {
    assert(/^babydeer \d+\.\d+\.\d+/.test(run(babydeer, ["--version"])), "no version");
  });
  for (const name of ["plain.zip", "secret.7z", "secret.egg", "plain.alz", "plain.tar.zst"]) {
    await step(`${name}: create, list, test, extract`, () => {
      const env = { ...process.env, TRY_PASSWORD: "비밀 번호 1" };
      const password = name.startsWith("secret") ? ["--password-env", "TRY_PASSWORD"] : [];
      const archive = join(work, name);
      run(babydeer, ["create", archive, tree, ...password], { env });
      const { ok, data } = JSON.parse(
        run(babydeer, ["list", archive, "--json", ...password], { env }),
      );
      assert(ok && data.entries.length >= 203, "the list is not complete");
      run(babydeer, ["test", archive, ...password], { env });
      const out = join(work, `out ${name}`);
      run(babydeer, ["extract", archive, "-o", out, ...password], { env });
      assertSame(join(out, "사진과 문서"));
      rmSync(out, { recursive: true });
    });
  }
  for (const format of ["egg", "alz"]) {
    await step(`Self-extracting ${format.toUpperCase()} archive`, () => {
      const program = join(work, `photos-${format}.exe`);
      run(babydeer, ["create", program, simple, "--format", format, "--sfx", "--test"]);
      run(babydeer, ["test", program]);
      if (system !== "win32") return;
      const out = join(work, `out-${format}-sfx`);
      run(program, ["/S", `/D=${out}`]);
      assertSame(join(out, basename(simple)), undefined, simple);
    });
  }
  await step("photos.exe: a self-extracting program", () => {
    const program = join(work, "photos.exe");
    run(babydeer, ["create", program, tree, "--sfx", "--test"]);
    if (system !== "win32") return;
    const out = join(work, "out photos");
    run(program, ["/S", `/D=${out}`]);
    assertSame(join(out, "사진과 문서"));
  });
}

/** Archives of BabyDeer have to work for people who do not have it: open them with what
 * the system itself offers. */
async function useSystem(babydeer, programs) {
  for (const [type, what, extract, source = tree] of programs) {
    await step(`${what} opens a .${type} archive`, async () => {
      const name = basename(source);
      // Some of them only open what has a simple name itself.
      const archive = join(work, `${source === tree ? "names" : "simple"}.${type}`);
      if (!existsSync(archive)) run(babydeer, ["create", archive, source]);
      const out = join(work, `out ${type} ${what}`);
      mkdirSync(out);
      const isFile = ([name]) => !name.endsWith("/");
      // Cabinets do not know empty folders.
      const matters = type === "cab" ? isFile : () => true;
      const check = (folder) => assertSame(join(folder, name), matters, source);
      await extract(archive, out, check, contents(source).filter(isFile).length);
    });
  }
}

/** The usual case: a program that extracts to a folder. */
const extracting = (action) => (archive, out, check, count) => {
  action(archive, out, count);
  check(out);
};

/** Git brings programs with the same names. */
const ofWindows = (name) => `C:\\Windows\\System32\\${name}.exe`;

/** The installer registers the DLL classes. Setup attaches the classic handler. */
function checkExplorer(installed, signedMenu) {
  const dll = join(process.env.LOCALAPPDATA, "Baby Deer", "BabyDeerExplorer.dll");
  assert(existsSync(dll) === installed, `unexpected installation state of ${dll}`);
  powershell(String.raw`
    $ErrorActionPreference = 'Stop'
    $preview = '{c413129f-b980-4785-bcdc-73411f8903b9}'
    $classic = '{e132b35e-166c-4e42-bdac-e5abc35c428e}'
    $root = [Microsoft.Win32.RegistryKey]::OpenBaseKey('CurrentUser', 'Registry64')
    $dll = Join-Path $env:LOCALAPPDATA 'Baby Deer\BabyDeerExplorer.dll'
    foreach ($id in $preview, $classic) {
      $class = $root.OpenSubKey("Software\Classes\CLSID\$id")
      if ($${installed}) {
        $server = $class.OpenSubKey('InprocServer32')
        if ($server.GetValue('') -ne $dll -or $server.GetValue('ThreadingModel') -ne 'Apartment') {
          throw "Incorrect Explorer DLL registration for $id"
        }
      } elseif ($class) {
        throw "Explorer DLL still registered for $id"
      }
    }
    $handlers = $root.OpenSubKey('Software\Microsoft\Windows\CurrentVersion\PreviewHandlers')
    $name = if ($handlers) { $handlers.GetValue($preview) }
    $expected = if ($${installed}) { 'Baby Deer' }
    if ($name -ne $expected) { throw 'Unexpected Explorer preview handler' }
    foreach ($type in '*', 'Directory') {
      $key = $root.OpenSubKey("Software\Classes\$type\shellex\ContextMenuHandlers\BabyDeer")
      if ($${installed}) {
        if ($key.GetValue('') -ne $classic) { throw "Wrong classic menu for $type" }
      } elseif ($key) { throw "Classic menu still registered for $type" }
    }
    if ($${signedMenu} -and [Environment]::OSVersion.Version.Build -ge 22000 -and
        (Get-CimInstance Win32_OperatingSystem).ProductType -eq 1) {
      $menu = Get-AppxPackage -Name io.github.gcjjyy.BabyDeer.Explorer
      if ([bool]$menu -ne $${installed}) { throw 'Unexpected Explorer menu registration' }
    }`);
}

/** Start the window with an archive and see that it opens it. */
async function useWindow(open, stop) {
  for (const name of ["plain.zip", "secret.egg"]) {
    await step(`the window opens ${name}`, async () => {
      open(join(work, name));
      try {
        await until(`a window with ${name}`, () => windows().includes(name));
        await sleep(3000);
        // The questions of the setup must not be in front of it.
        const titles = windows()
          .split(/[\n,]/)
          .map((title) => title.trim());
        const other = titles.find((title) => ["Baby Deer", "아기사슴"].includes(title));
        assert(!other, `there is another window: ${titles.join(" | ")}`);
      } finally {
        picture(`window-${name}`);
      }
      stop();
    });
  }
}

const systems = {
  async win32() {
    const folder = join(process.env.LOCALAPPDATA, "Baby Deer");
    const babydeer = join(folder, "bin", "babydeer.exe");
    const gui = join(folder, "babydeer-gui.exe");
    await step("install", () => {
      run(only(/setup\.exe$/), ["/S"]);
      assert(existsSync(babydeer) && existsSync(gui), "the programs are missing");
    });
    const signedMenu = existsSync(join(folder, "BabyDeerExplorer.msix"));
    await useCommand(babydeer);
    const tar = extracting((archive, out) => run(ofWindows("tar"), ["-xf", archive, "-C", out]));
    // It copies in the background.
    const explorer = extracting((archive, out, count) => powershell(`
      $shell = New-Object -ComObject Shell.Application
      $shell.NameSpace('${out}').CopyHere($shell.NameSpace('${archive}').Items(), 0x614)
      foreach ($i in 1..60) {
        if ((Get-ChildItem -Recurse -File -LiteralPath '${out}').Count -ge ${count}) { break }
        Start-Sleep 1
      }
      Start-Sleep 2`)); // prettier-ignore
    await useSystem(babydeer, [
      ["zip", "the Explorer", explorer],
      ["zip", "Expand-Archive", extracting((archive, out) => powershell(
        `Expand-Archive -LiteralPath '${archive}' -DestinationPath '${out}'`))],
      ["7z", "tar", tar, simple],
      ["tar.gz", "tar", tar, simple],
      ["cab", "expand", extracting((archive, out) =>
        run(ofWindows("expand"), [archive, "-F:*", out]))],
      ["cab", "extrac32", extracting((archive, out) =>
        run(ofWindows("extrac32"), ["/Y", "/E", "/L", out, archive])), simple],
      ["iso", "Windows", (archive, out, check) => {
        const drive = powershell(
          `(Mount-DiskImage -ImagePath '${archive}' -PassThru | Get-Volume).DriveLetter`).trim();
        try {
          check(`${drive}:\\`);
        } finally {
          powershell(`Dismount-DiskImage -ImagePath '${archive}' | Out-Null`);
        }
      }],
    ]); // prettier-ignore
    await step("first start", async () => {
      spawn(gui, [], { detached: true, stdio: "ignore" }).unref();
      await until("the window", () => /Baby Deer|아기사슴/.test(windows()));
      await sleep(3000);
      picture("first-start");
      run("taskkill", ["/F", "/IM", "babydeer-gui.exe"]);
    });
    await step("setup with the recommended answers", () => {
      run(babydeer, ["setup", "--defaults"]);
      run(babydeer, ["setup", "--status"]);
    });
    await step("Explorer integration", () => checkExplorer(true, signedMenu));
    await useWindow(
      (archive) => spawn(gui, [archive], { detached: true, stdio: "ignore" }).unref(),
      () => run("taskkill", ["/F", "/IM", "babydeer-gui.exe"]),
    );
    await step("the command works in a new terminal", () => {
      const path = powershell("[Environment]::GetEnvironmentVariable('Path', 'User')");
      assert(path.toLowerCase().includes(join(folder, "bin").toLowerCase()), "not in PATH");
    });
    await step("uninstall", async () => {
      const uninstaller = readdirSync(folder).find((name) => /^uninstall.*\.exe$/i.test(name));
      run(join(folder, uninstaller), ["/S"]);
      await until("the folder to be gone", () => !existsSync(babydeer));
      checkExplorer(false, signedMenu);
      const left = powershell(
        "Get-ChildItem HKCU:\\Software\\Classes | Where-Object Name -Match 'BabyDeer' | ForEach-Object Name",
      );
      assert(left.trim() === "", `left in the registry: ${left}`);
    });
  },

  async darwin() {
    const app = "/Applications/Baby Deer.app";
    const babydeer = join(app, "Contents/MacOS/babydeer");
    await step("install", () => {
      const volume = join(work, "volume");
      run("hdiutil", ["attach", only(/\.dmg$/), "-nobrowse", "-mountpoint", volume]);
      cpSync(join(volume, "Baby Deer.app"), app, { recursive: true, verbatimSymlinks: true });
      run("hdiutil", ["detach", volume]);
      run("codesign", ["--verify", "--deep", "--strict", "--verbose=2", app]);
      const info = join(app, "Contents/Info.plist");
      const reason = run("plutil", [
        "-extract", "NSAppleEventsUsageDescription", "raw", "-o", "-", info,
      ]);
      assert(reason.trim(), "missing reason for controlling System Events");
      const input = execFileSync("codesign", ["-d", "--entitlements", "-", "--xml", app]);
      const rights = JSON.parse(run("plutil", ["-convert", "json", "-o", "-", "-"], { input }));
      assert(
        rights["com.apple.security.automation.apple-events"] === true,
        "missing Apple Events entitlement",
      );
      const architectures = run("lipo", ["-archs", babydeer]);
      assert(/x86_64/.test(architectures) && /arm64/.test(architectures), architectures);
    });
    await step("Manual and shell completions", () => {
      const resources = join(app, "Contents/Resources");
      for (const file of ["man/babydeer.1", "man/babydeer-extract.1",
                          "completions/babydeer.bash", "completions/_babydeer",
                          "completions/babydeer.fish"]) {
        assert(readFileSync(join(resources, file), "utf8").toLowerCase().includes("babydeer"), file);
      }
    });
    await step("Finder Quick Look extension", () => {
      const plugin = join(app, "Contents/PlugIns/BabyDeerPreview.appex");
      const info = join(plugin, "Contents/Info.plist");
      run("codesign", ["--verify", "--deep", "--strict", plugin]);
      const metadata = JSON.parse(run("plutil", ["-convert", "json", "-o", "-", info]));
      const attributes = metadata.NSExtension.NSExtensionAttributes;
      assert(attributes.QLIsDataBasedPreview, "expected data-based Quick Look previews");
      assert(attributes.QLSupportedContentTypes.includes("public.zip-archive"), "ZIP unavailable");
      for (const name of ["MacOS/BabyDeerPreview", "Helpers/babydeer-list"]) {
        const archs = run("lipo", ["-archs", join(plugin, "Contents", name)]);
        assert(/x86_64/.test(archs) && /arm64/.test(archs), archs);
      }
    });
    await useCommand(babydeer);
    const tar = extracting((archive, out) => run("/usr/bin/tar", ["-xf", archive, "-C", out]));
    await useSystem(babydeer, [
      // The Finder uses the same library.
      ["zip", "ditto", extracting((archive, out) => run("ditto", ["-x", "-k", archive, out]))],
      ["zip", "unzip", extracting((archive, out) =>
        run("/usr/bin/unzip", ["-q", archive, "-d", out]))],
      ["7z", "tar", tar],
      ["tar.gz", "tar", tar],
      ["iso", "macOS", (archive, out, check) => {
        run("hdiutil", ["attach", archive, "-nobrowse", "-readonly", "-mountpoint", out]);
        try {
          check(out);
        } finally {
          run("hdiutil", ["detach", out]);
        }
      }],
    ]); // prettier-ignore
    await step("first start", async () => {
      run("open", ["-a", app]);
      await until("the window", () => /Baby Deer|아기사슴/.test(windows()));
      await sleep(3000);
      picture("first-start");
      run("pkill", ["-f", "Baby Deer.app"]);
    });
    await useWindow(
      (archive) => run("open", ["-a", app, archive]),
      () => run("pkill", ["-f", "Baby Deer.app"]),
    );
    await step("Korean Finder extraction window", async () => {
      // Exercise the native title bar and WebKit together. The browser tests only
      // measure the page. Capture the time and speed while the job is still running.
      const source = join(work, "photos");
      const folder = join(work, "progress");
      const archive = join(folder, "여행 사진.zip");
      const out = join(folder, "photos");
      mkdirSync(source);
      mkdirSync(folder);
      const count = 25000;
      const bytes = Buffer.alloc(4096, "Baby Deer");
      for (let i = 0; i < count; i++) writeFileSync(join(source, `${i}.bin`), bytes);
      run(babydeer, ["create", archive, source, "--level", "0"]);
      run(babydeer, ["config", "set", "language", "ko"]);
      try {
        run("open", ["-n", "-a", app, "--args", "--shell-verb", "extract-here", archive]);
        const written = () => (existsSync(out) ? readdirSync(out).length : 0);
        await until("extraction to start", () => written() >= count / 10);
        picture("finder-extraction-ko");
        await until("all files to appear", () => written() === count, 120);
        assert(readFileSync(join(out, "0.bin")).equals(bytes), "wrong extracted contents");
      } finally {
        run(babydeer, ["config", "unset", "language"]);
      }
    });
    const services = join(homedir(), "Library/Services");
    if (process.env.RUNNER_ENVIRONMENT === "github-hosted") {
      await step("install Finder Quick Actions", () => {
        // Changing default apps can ask for confirmation on macOS.
        run(babydeer, ["setup", "--answers", "-"], { input: JSON.stringify({ menu: true }) });
      });
      for (const action of ["extract-here", "extract-smart"]) {
        await step(`Finder Quick Action: ${action}`, async () => {
          const name = readdirSync(services).find(
            (n) => n.startsWith("babydeer-") && n.endsWith(`-${action}.workflow`),
          );
          assert(name, `no workflow for ${action}`);
          const workflow = join(services, name);
          const info = join(workflow, "Contents/Info.plist");
          const types = run("plutil", [
            "-extract",
            "NSServices.0.NSSendFileTypes",
            "json",
            "-o",
            "-",
            info,
          ]);
          assert(JSON.parse(types).includes("public.zip-archive"), "not offered for ZIP files");

          // Two top-level files make the difference between the two actions visible.
          const folder = join(work, action);
          mkdirSync(folder);
          const archive = join(folder, "A & B.zip");
          const files = ["읽어 보세요.txt", "Übersicht & café.md"];
          run(babydeer, ["create", archive, ...files.map((file) => join(tree, file))]);
          run("automator", ["-i", archive, workflow]);
          const out = action === "extract-here" ? folder : join(folder, "A & B");
          await until(action, () => files.every((file) => existsSync(join(out, file))));
          for (const file of files) {
            const expected = readFileSync(join(tree, file));
            assert(readFileSync(join(out, file)).equals(expected), `wrong contents of ${file}`);
          }
        });
      }
    }
    await step("remove everything it registered", () => {
      run(babydeer, ["setup", "--undo", "--yes"]);
      const left = existsSync(services)
        ? readdirSync(services).filter((n) => /babydeer/i.test(n))
        : [];
      assert(left.length === 0, `left: ${left.join(", ")}`);
    });
  },

  async linux() {
    const apt = ["-o", "Dpkg::Use-Pty=0", "-y"];
    await step("tools for this trial", () => {
      run("sudo", ["apt-get", "update", "-qq"]);
      run("sudo", ["apt-get", "install", "-qq", ...apt, "xvfb", "openbox", "xdotool", "imagemagick",
        "dbus-x11", "xdg-utils", "fonts-noto-cjk", "desktop-file-utils", "unzip"]); // prettier-ignore
    });
    process.env.DISPLAY = ":77";
    // Otherwise xdg-open guesses types by the content alone, as it would without a desktop.
    process.env.XDG_CURRENT_DESKTOP = "GNOME";
    spawn("Xvfb", [":77", "-screen", "0", "1280x800x24"], {
      detached: true,
      stdio: "ignore",
    }).unref();
    await sleep(2000);
    spawn("openbox", [], { detached: true, stdio: "ignore" }).unref();

    await step("install the deb", () => {
      run("sudo", ["apt-get", "install", ...apt, only(/\.deb$/)]);
      run("desktop-file-validate", ["/usr/share/applications/babydeer.desktop"]);
    });
    await useCommand("babydeer");
    const tar = extracting((archive, out) => run("tar", ["-xf", archive, "-C", out]));
    await useSystem("babydeer", [
      ["zip", "unzip", extracting((archive, out) => run("unzip", ["-q", archive, "-d", out]))],
      ["tar.gz", "tar", tar],
      ["tar.xz", "tar", tar],
      ["iso", "Linux", (archive, out, check) => {
        run("sudo", ["mount", "-o", "loop,ro", archive, out]);
        try {
          check(out);
        } finally {
          run("sudo", ["umount", out]);
        }
      }],
    ]); // prettier-ignore
    await step("first start", async () => {
      spawn("babydeer-gui", [], { detached: true, stdio: "ignore" }).unref();
      await until("the window", () => /Baby Deer|아기사슴/.test(windows()));
      await sleep(3000);
      picture("first-start");
      run("pkill", ["babydeer-gui"]);
    });
    await step("setup with the recommended answers", () => {
      run("babydeer", ["setup", "--defaults"]);
      const program = run("xdg-mime", ["query", "default", "application/x-alz"]);
      assert(/babydeer/.test(program), `ALZ opens with ${program}`);
    });
    await useWindow(
      (archive) => spawn("xdg-open", [archive], { detached: true, stdio: "ignore" }).unref(),
      () => run("pkill", ["babydeer-gui"]),
    );
    await step("remove the deb", () => {
      run("babydeer", ["setup", "--undo", "--yes"]);
      run("sudo", ["apt-get", "remove", ...apt, "babydeer"]);
      assert(!existsSync("/usr/bin/babydeer"), "the command is still there");
    });
    await step("the AppImage", async () => {
      const image = only(/\.AppImage$/);
      run("chmod", ["+x", image]);
      const env = { ...process.env, APPIMAGE_EXTRACT_AND_RUN: "1" };
      spawn(image, [join(work, "plain.zip")], { env, detached: true, stdio: "ignore" }).unref();
      await until("a window with plain.zip", () => windows().includes("plain.zip"));
      await sleep(3000);
      picture("appimage");
    });
    await step("the rpm on Fedora", () => {
      run("docker", ["run", "--rm", "-v", `${packages}:/dist:ro`, "fedora:latest", "sh", "-c",
        "dnf -y -q install /dist/*.rpm && babydeer --version && babydeer create /tmp/a.zip /etc/dnf && babydeer test /tmp/a.zip"]); // prettier-ignore
    });
  },
};

await systems[system]();

await step("the command line program on its own", () => {
  const folder = mkdtempSync(join(tmpdir(), "babydeer-alone-"));
  const archive = only(/^babydeer-\d.*\.(zip|tar\.gz)$/);
  // The one of Windows reads ZIP as well.
  execFileSync(system === "win32" ? ofWindows("tar") : "tar", ["-xf", archive, "-C", folder]);
  const inside = readdirSync(folder, { recursive: true, encoding: "utf8" });
  const program = inside.find((name) => /(^|[\\/])babydeer(\.exe)?$/.test(name));
  assert(program, `no program in ${inside.join(", ")}`);
  assert(
    inside.some((name) => /LICENSE/.test(name)),
    "no licence",
  );
  run(join(folder, program), ["--version"]);
});

console.log(failures ? `${failures} steps failed` : "everything works");
process.exitCode = failures ? 1 : 0;
