import { expect, test, type Page } from "@playwright/test";
import { panel, watchOutside } from "./window";

const settings = (page: Page) => page.evaluate(() => mock.startup().then((s) => s.settings));
const system = (page: Page) => page.evaluate(() => mock.systemState());
const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });

async function choose(page: Page, label: string, option: string) {
  await page.getByRole("button", { name: new RegExp(`^${label}`) }).click();
  await page.getByRole("option", { name: option, exact: true }).click();
}

test("changes apply at once and a page can be reset", async ({ page }) => {
  await page.goto("/?view=settings");
  await expect(page.getByRole("heading", { level: 2 })).toHaveText("General");
  await expect(button(page, "Reset this page")).toHaveCount(0);
  await choose(page, "Appearance", "Dark");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await choose(page, "Language", "한국어");
  await expect(page.getByRole("heading", { level: 2 })).toHaveText("일반");
  expect(await settings(page)).toMatchObject({ theme: "dark", language: "ko" });

  await button(page, "이 페이지 초기화").click();
  await expect(page.getByRole("heading", { level: 2 })).toHaveText("General");
  expect(await settings(page)).toMatchObject({ theme: "system", language: null });
  await button(page, "Undo").click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  expect(await settings(page)).toMatchObject({ theme: "dark", language: "ko" });
});

test("finds any setting by its words", async ({ page }) => {
  await page.goto("/?view=settings");
  await expect(page.getByRole("heading", { level: 2 })).toBeVisible();
  await page.keyboard.press("Control+f");
  await page.keyboard.type("overwrite");
  await expect(page.getByRole("heading", { level: 2 })).toHaveText(["Extracting"]);
  await choose(page, "If a file already exists", "Keep both");
  expect(await settings(page)).toMatchObject({ extract: { conflicts: "rename" } });
  await page.getByRole("searchbox").fill("trash");
  await expect(page.getByRole("heading", { level: 2 })).toHaveText(["Extracting", "Compressing"]);
  await expect(page.getByRole("checkbox")).toHaveCount(2);
  await page.getByRole("searchbox").fill("toaster");
  await expect(page.getByText("No settings found for ‘toaster’")).toBeVisible();
  await button(page, "Passwords").click();
  await expect(page.getByRole("searchbox")).toHaveValue("");
  await expect(page.getByRole("heading", { level: 2 })).toHaveText("Passwords");
});

test("connects file types, as far as the system allows it", async ({ page }) => {
  await page.goto("/?view=settings&page=files&platform=windows&fail=system&speed=20");
  await page.getByRole("checkbox", { name: "Common" }).check();
  await expect(page.getByText("Your confirmation is needed for ZIP")).toBeVisible();
  await expect(page.getByRole("checkbox", { name: "ZIP", exact: true })).not.toBeChecked();
  await expect(page.getByRole("checkbox", { name: "7z", exact: true })).toBeChecked();
  await page.evaluate(() => mock.confirmInSystem());
  await expect(page.getByText("Your confirmation is needed for ZIP")).toHaveCount(0);
  await expect(page.getByRole("checkbox", { name: "ZIP", exact: true })).toBeChecked();
});

test("says why there can be no right-click menu", async ({ page }) => {
  await page.goto("/?view=settings&page=menu&fail=menu");
  const menu = page.getByRole("checkbox", { name: "Baby Deer in the right-click menu" });
  await expect(menu).toBeDisabled();
  await expect(menu).toHaveAccessibleDescription(/does not allow more entries/);
});

test("explains how to retry when Finder actions could not be installed", async ({ page }) => {
  await page.goto("/?view=settings&page=menu&platform=macos&speed=20");
  const menu = page.getByRole("checkbox", { name: "Baby Deer in the right-click menu" });
  await expect(menu).toHaveAccessibleDescription(/Finder.*Quick Actions.*Services/);
  await page.evaluate(() => {
    mock.changeSystem = () => mock.systemState();
  });
  await menu.click();
  await expect(page.getByRole("alert")).toContainText(/Applications/);
  await expect(menu).not.toBeChecked();
});

test("arranges the right-click menu", async ({ page }) => {
  await page.goto("/?view=settings&page=menu&speed=20");
  const entries = page.getByRole("region", { name: "Right-click menu" }).getByRole("listitem");
  await page.getByRole("checkbox", { name: "Baby Deer in the right-click menu" }).check();
  await expect(entries.first()).toContainText("Extract here");
  await expect(page.getByRole("checkbox", { name: "Smart extract" })).toBeChecked();
  await button(page, "Move ‘Extract here’ down").click();
  await page.keyboard.press("Enter");
  await expect(entries.nth(2)).toContainText("Extract here");
  await page.getByRole("checkbox", { name: "Checksums" }).check();
  await expect
    .poll(async () => (await system(page)).menu.items.map((item) => item.id).slice(0, 3))
    .toEqual(["extract-smart", "extract-folder", "extract-here"]);
  await expect
    .poll(async () => (await system(page)).menu.items.at(-1))
    .toEqual({ id: "checksums", enabled: true });
});

test("keeps passwords by name", async ({ page }) => {
  await page.goto("/?view=settings&page=passwords");
  await button(page, "Add password").click();
  await expect(panel(page).getByLabel("Name")).toBeFocused();
  await page.keyboard.type("Diaries");
  await panel(page).getByLabel("Password", { exact: true }).fill("moon");
  await page.keyboard.press("Enter");
  const entry = page.getByRole("listitem").filter({ hasText: "Diaries" });
  await entry.getByRole("button", { name: "Rename" }).click();
  await page.keyboard.press("Control+a");
  await page.keyboard.type("Letters");
  await page.keyboard.press("Enter");
  await page
    .getByRole("listitem")
    .filter({ hasText: "Letters" })
    .getByRole("button", { name: "Remove" })
    .click();
  await expect(panel(page)).toHaveAccessibleName("Remove the saved password ‘Letters’?");
  await panel(page).getByRole("button", { name: "Remove" }).click();
  await expect(page.getByText("Letters")).toHaveCount(0);
});

test("saves all settings to a file and says if that fails", async ({ page }) => {
  await page.goto("/?view=settings");
  const outside = watchOutside(page);
  await button(page, "Save…").click();
  await expect(page.locator(".tooltip")).toHaveText("Saved");
  expect(outside).toEqual([
    expect.stringMatching(/^write the settings to .*Baby Deer settings\.json$/),
  ]);

  await page.goto("/?view=settings&fail=settings");
  await button(page, "Load…").click();
  await expect(panel(page)).toBeVisible();
});

test("tells AI assistants about the command", async ({ page }) => {
  await page.goto("/?view=settings&page=terminal&speed=20");
  await page.getByRole("checkbox", { name: "Command babydeer in every terminal" }).check();
  await expect(page.getByText("Installed as /usr/local/bin/babydeer")).toBeVisible();
  const outside = watchOutside(page);
  await button(page, "Copy").click();
  await expect(page.locator(".tooltip")).toHaveText("Copied");
  expect(outside[0]).toContain("babydeer guide");
});

test("previews custom names and saves only valid templates", async ({ page }) => {
  await page.goto("/?view=settings&page=create");
  await choose(page, "Date in archive name", "Custom name");
  const pattern = page.getByRole("textbox", { name: "Custom name" });
  await pattern.fill("Work-{name}_%Y");
  await expect(page.getByText(/^Work-archive_\d{4}\.zip$/)).toBeVisible();
  await pattern.fill("../{name}");
  await expect(pattern).toHaveAttribute("aria-invalid", "true");
  await expect
    .poll(() => settings(page))
    .toMatchObject({
      create: { dateSuffix: "custom", nameTemplate: "Work-{name}_%Y" },
    });
  await button(page, "Reset this page").click();
  await expect(pattern).toHaveCount(0);
});

test("archive limits, dated names and opt-in updates can be reset", async ({ page }) => {
  await page.goto("/?view=settings&page=extract");
  const count = page.getByLabel("Maximum entries per archive");
  await count.fill("250");
  await count.blur();
  const size = page.getByLabel("Maximum unpacked size (MiB)");
  await size.fill("420");
  await size.blur();
  await expect
    .poll(() => settings(page))
    .toMatchObject({ extract: { maxFiles: 250, maxMib: 420 } });
  await button(page, "Reset this page").click();
  await expect.poll(() => settings(page)).toMatchObject({ extract: { maxFiles: 0, maxMib: 0 } });
  await button(page, "Compressing").click();
  await choose(page, "Date in archive name", "archive_2026-12-27_15-30-00");
  await expect.poll(() => settings(page)).toMatchObject({ create: { dateSuffix: "datetime" } });
  await button(page, "About").click();
  const updates = page.getByRole("checkbox", { name: "Check GitHub for updates on startup" });
  await expect(updates).not.toBeChecked();
  await button(page, "Check for updates").click();
  await expect(page.getByText("Baby Deer is up to date.")).toBeVisible();
  await updates.check();
  await expect.poll(() => settings(page)).toMatchObject({ checkUpdates: true });
  const install = page.getByRole("checkbox", { name: /Install automatically/ });
  await expect(install).not.toBeChecked();
  await install.check();
  await expect.poll(() => settings(page)).toMatchObject({ autoInstallUpdates: true });
  await updates.uncheck();
  await expect(install).not.toBeVisible();
  await expect
    .poll(() => settings(page))
    .toMatchObject({ checkUpdates: false, autoInstallUpdates: false });
  await updates.check();
  await button(page, "Reset this page").click();
  await expect(updates).not.toBeChecked();
});

test("applies the accent in both themes and restores green on reset", async ({ page }) => {
  await page.goto("/?view=settings");
  const root = page.locator("html");
  await expect(root).toHaveAttribute("data-accent", "green");
  await choose(page, "Accent color", "Blue");
  await expect(root).toHaveAttribute("data-accent", "blue");
  await choose(page, "Appearance", "Dark");
  await expect(root).toHaveAttribute("data-accent", "blue");
  await choose(page, "Accent color", "Violet");
  await expect(root).toHaveAttribute("data-accent", "violet");
  await button(page, "Reset this page").click();
  await expect(root).toHaveAttribute("data-accent", "green");
});

test("a verified update offers ten seconds to cancel on the start screen", async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 440 });
  await page.addInitScript(() => {
    Object.defineProperty(window, "mock", {
      configurable: true,
      set(backend: typeof mock) {
        Object.defineProperty(window, "mock", { value: backend, configurable: true });
        const startup = backend.startup.bind(backend);
        backend.startup = async () => {
          const data = await startup();
          data.settings.checkUpdates = data.settings.autoInstallUpdates = true;
          return data;
        };
        backend.checkUpdate = async (mode) => {
          document.documentElement.dataset["updates"] =
            (document.documentElement.dataset["updates"] ?? "") + mode + " ";
          return "2.0.0";
        };
      },
    });
  });
  await page.goto("/?view=start");
  await expect(
    page.getByText("Installing 2.0.0 and restarting in", { exact: false }),
  ).toBeVisible();
  await button(page, "Cancel").click();
  await expect(button(page, "Install version 2.0.0")).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("data-updates", "prepare discard ");
});

test("adds, edits and removes a local extraction shortcut in the menu", async ({ page }) => {
  await page.goto("/?view=settings&page=menu&speed=20");
  await page.getByRole("checkbox", { name: "Baby Deer in the right-click menu" }).check();
  await button(page, "Add folder").click();
  const name = page.getByRole("textbox", { name: "Name", exact: true });
  await expect(name).toHaveValue("Travel");
  await name.fill("Trips");
  await choose(page, "New folder", "Always");
  await choose(page, "If a file already exists", "Keep both");
  await button(page, "Save preset").click();
  const preset = {
    name: "Trips",
    path: "/home/mina/Documents/Travel",
    folder: "always",
    conflicts: "rename",
  };
  await expect.poll(async () => (await settings(page)).extractPresets).toEqual([preset]);
  await expect(page.getByText("Extract to Trips", { exact: true })).toHaveCount(1);
  await button(page, "Add folder").click();
  await name.fill("Trips");
  await expect(button(page, "Save preset")).toBeDisabled();
  await button(page, "Cancel").click();
  await button(page, "Change").click();
  await name.fill("Summer");
  await name.press("Enter");
  await expect
    .poll(async () => (await settings(page)).extractPresets)
    .toEqual([{ ...preset, name: "Summer" }]);
  await button(page, "Remove").click();
  await expect.poll(async () => (await settings(page)).extractPresets).toEqual([]);
  await button(page, "Undo").click();
  await expect(page.getByText("Extract to Summer", { exact: true })).toHaveCount(1);
});

test("finds and selects a ZIP encoder from the engine's method list", async ({ page }) => {
  await page.goto("/?view=settings");
  await page.getByRole("searchbox").fill("zopfli");
  await expect(page.getByRole("heading", { level: 2 })).toHaveText("Compressing");
  await choose(page, "Method", "Zopfli (Deflate)");
  await expect
    .poll(() => settings(page))
    .toMatchObject({ create: { format: "zip", method: "zopfli" } });
});
