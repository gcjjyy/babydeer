/** Build and sign the Finder preview extension before Tauri seals the parent bundle. */
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const name = "BabyDeerPreview";
const source = join(import.meta.dirname, "../src-tauri/macos/quicklook");
const swift = (file) => join(source, file + ".swift");
const run = (program, ...args) => execFileSync(program, args, { stdio: "inherit" });

function plist(path, data) {
  execFileSync("plutil", ["-convert", "xml1", "-o", path, "-"], { input: JSON.stringify(data) });
}

export function extensionInfo(application, version, declarations) {
  const types = declarations.CFBundleDocumentTypes.flatMap((item) => item.LSItemContentTypes);
  if (!types.includes("public.zip-archive")) throw new Error("Missing archive content types");
  return {
    CFBundleIdentifier: application.identifier + ".preview",
    CFBundleName: name,
    CFBundleDisplayName: application.productName,
    CFBundleExecutable: name,
    CFBundleVersion: version,
    CFBundleShortVersionString: version,
    CFBundleInfoDictionaryVersion: "6.0",
    CFBundlePackageType: "XPC!",
    LSMinimumSystemVersion: "13.3",
    NSExtension: {
      NSExtensionPointIdentifier: "com.apple.quicklook.preview",
      NSExtensionPrincipalClass: name + ".PreviewProvider",
      NSExtensionAttributes: {
        QLIsDataBasedPreview: true,
        QLSupportedContentTypes: [...new Set(types)],
      },
    },
  };
}

export function buildQuickLook({ generated, target, babydeer, names }) {
  const application = JSON.parse(readFileSync(join(generated, "../tauri.conf.json"), "utf8"));
  const { version } = JSON.parse(readFileSync(join(generated, "../../package.json"), "utf8"));
  const declarations = execFileSync(
    "plutil",
    ["-convert", "json", "-o", "-", join(names, "Info.plist")],
    { encoding: "utf8" },
  );
  const info = extensionInfo(application, version, JSON.parse(declarations));
  const bundle = join(generated, name + ".appex");
  const contents = join(bundle, "Contents");
  const executable = join(contents, "MacOS", name);
  const helper = join(contents, "Helpers/babydeer-list");
  mkdirSync(join(contents, "MacOS"), { recursive: true });
  mkdirSync(join(contents, "Helpers"));
  plist(join(contents, "Info.plist"), info);

  const architectures =
    target === "universal-apple-darwin"
      ? ["x86_64", "arm64"]
      : [target.startsWith("aarch64") ? "arm64" : "x86_64"];
  const binaries = architectures.map((arch) => {
    const binary = join(generated, name + "-" + arch);
    run(
      "xcrun",
      "--sdk",
      "macosx",
      "swiftc",
      "-swift-version",
      "5",
      "-O",
      "-target",
      arch + "-apple-macosx13.3",
      "-module-name",
      name,
      "-application-extension",
      "-parse-as-library",
      "-emit-executable",
      "-Xlinker",
      "-e",
      "-Xlinker",
      "_NSExtensionMain",
      swift("Listing"),
      swift("PreviewProvider"),
      "-o",
      binary,
    );
    return binary;
  });
  if (binaries.length > 1) run("lipo", "-create", ...binaries, "-output", executable);
  else copyFileSync(binaries[0], executable);

  // The extension's helper inherits its sandbox. The normal command remains usable in a shell.
  copyFileSync(babydeer, helper);
  const identity = process.env.APPLE_SIGNING_IDENTITY || "-";
  function sign(path, entitlements) {
    const file = join(generated, "preview-entitlements.plist");
    plist(file, { "com.apple.security.app-sandbox": true, ...entitlements });
    run(
      "codesign",
      "--force",
      "--options",
      "runtime",
      "--sign",
      identity,
      ...(identity === "-" ? [] : ["--timestamp"]),
      "--entitlements",
      file,
      path,
    );
  }
  sign(helper, { "com.apple.security.inherit": true });
  sign(bundle, { "com.apple.security.files.user-selected.read-only": true });
  run("codesign", "--verify", "--strict", "--deep", bundle);

  if (
    target === "universal-apple-darwin" ||
    target.startsWith(process.arch === "arm64" ? "aarch64" : "x86_64")
  ) {
    const test = join(generated, "check-preview");
    run(
      "xcrun",
      "--sdk",
      "macosx",
      "swiftc",
      "-swift-version",
      "5",
      "-parse-as-library",
      swift("Listing"),
      swift("Smoke"),
      "-o",
      test,
    );
    const input = join(generated, "아기사슴 & example.txt");
    const archive = join(generated, "check-preview.zip");
    writeFileSync(input, "BabyDeer");
    run(babydeer, "create", archive, input);
    run(test, archive, babydeer);
  }
  return bundle;
}
