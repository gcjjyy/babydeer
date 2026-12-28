import { expect, test, type Page } from "@playwright/test";
import { fileList, panel, row, watchOutside } from "./window";

const main = (page: Page, name: string) => page.getByRole("button", { name, exact: true });
const name = (page: Page) => page.getByRole("textbox", { name: "Name" });

/** The job that something starts. */
async function requestOf(page: Page, act: () => Promise<void>): Promise<any> {
  const count = () => page.evaluate(() => mock.requests.length);
  const before = await count();
  await act();
  await expect.poll(count).toBe(before + 1);
  return page.evaluate(() => mock.requests.at(-1));
}

test("compresses dropped files after nothing but Enter", async ({ page }) => {
  await page.goto("/?speed=20");
  await expect(main(page, "Compress files")).toBeVisible();
  await page.evaluate(() => mock.drag("drop", mock.samples()));
  await expect(name(page)).toBeFocused();
  await expect(name(page)).toHaveValue("Documents");
  const outside = watchOutside(page);
  const request = await requestOf(page, () => page.keyboard.press("Enter"));
  expect(request).toMatchObject({
    kind: "create",
    output: "/home/mina/Documents/Documents.zip",
    password: null,
    options: { format: "zip", level: 5 },
  });
  await expect(page.getByRole("progressbar", { name: "Compressing" })).toBeVisible();
  await expect(page.getByRole("status")).toContainText(/^Compressed \d+ files/);
  expect(outside).toEqual([]);
  await main(page, "Attach to a new e-mail").click();
  expect(outside).toEqual(["open a mail composer"]);
  outside.length = 0;
  await main(page, "Show in folder").click();
  expect(outside).toEqual(["show /home/mina/Documents/Documents.zip in the file manager"]);
  // Another choice is the beginning of another archive.
  await page.getByRole("button", { name: "Smallest", exact: true }).click();
  await expect(main(page, "Compress")).toBeVisible();
});

test("keeps the name that was typed and what was chosen", async ({ page }) => {
  await page.goto("/?view=create");
  await expect(name(page)).toBeFocused();
  await page.keyboard.type("Spring");
  await page.getByLabel("Password", { exact: true }).fill("four lamps under the bridge");
  await expect(page.getByText("Hard to guess, even for experts.")).toBeVisible();
  await page.getByText("For Linux").click();
  await expect(page.getByLabel("Password", { exact: true })).toHaveCount(0);
  await page.getByText("7z", { exact: true }).click();
  await expect(name(page)).toHaveValue("Spring");
  await expect(page.getByLabel("Password", { exact: true })).toHaveValue(
    "four lamps under the bridge",
  );
  await expect(page.getByLabel("Hide the file names, too")).toBeChecked();
  await page.getByRole("button", { name: /^Split/ }).click();
  await page.getByRole("option", { name: "100 MB" }).click();
  const request = await requestOf(page, () => main(page, "Compress").click());
  expect(request).toMatchObject({
    output: "/home/mina/Documents/Spring.7z",
    password: "four lamps under the bridge",
    options: { format: "7z", encryptNames: true, volumeSize: 100 * 1024 ** 2 },
  });
});

test("uses a saved password by name and lets the user opt out of hiding names", async ({
  page,
}) => {
  await page.goto("/?view=create");
  await page.getByText("7z", { exact: true }).click();
  await page.getByLabel("Password", { exact: true }).fill("discard this");
  await main(page, "Saved passwords").click();
  await page.getByRole("menuitemradio", { name: "Home office" }).click();
  await expect(page.getByLabel("Password", { exact: true })).toHaveCount(0);
  await expect(page.getByText("Home office", { exact: true })).toBeVisible();
  const hide = page.getByLabel("Hide the file names, too");
  await expect(hide).toBeChecked();
  await main(page, "Clear").click();
  await expect(page.getByLabel("Password", { exact: true })).toHaveValue("");
  await expect(hide).toHaveCount(0);
  await main(page, "Saved passwords").click();
  await page.getByRole("menuitemradio", { name: "Home office" }).click();
  await hide.uncheck();
  const request = await requestOf(page, () => main(page, "Compress").click());
  expect(request).toMatchObject({
    password: null,
    savedPassword: "2",
    options: { format: "7z", encryptNames: false },
  });
  expect(JSON.stringify(request)).not.toContain("discard this");
  expect(JSON.stringify(request)).not.toContain("sun");
});

test("explains the expert options of every format", async ({ page }) => {
  await page.goto("/?view=create");
  await page.getByRole("button", { name: "More options" }).click();
  const more = page.locator(".more");
  // Those without a translation would be there in the words of the engine.
  const untranslated = more.locator('[lang="en"]');
  await expect(more.getByRole("button", { name: /^Encoding of names/ })).toBeVisible();
  await expect(more.getByText("Names of the parts")).toHaveCount(0);
  await page.getByRole("button", { name: /^Split/ }).click();
  await page.getByRole("option", { name: "100 MB" }).click();
  await more.getByRole("button", { name: /^Names of the parts/ }).click();
  await page.getByRole("option", { name: ".zip.001, .zip.002 …" }).click();
  await expect(untranslated).toHaveCount(0);
  const request = await requestOf(page, () => main(page, "Compress").click());
  expect(request.options.extra).toEqual({ split: "pieces" });
});

test("compresses every file on its own", async ({ page }) => {
  await page.goto("/?view=create&speed=50");
  await page.getByLabel("One archive per file").check();
  await expect(name(page)).toHaveCount(0);
  await expect(page.getByText("5 archives")).toBeVisible();
  const request = await requestOf(page, () => main(page, "Compress").click());
  expect(request).toMatchObject({ each: true, output: null });
  await expect(page.getByRole("status")).toContainText(/^Made 5 archives/);
});

test("makes a program that extracts itself", async ({ page }) => {
  await page.goto("/?view=create&sfx=on");
  await page.getByLabel("Self-extracting program").check();
  await expect(page.getByText(/^A program for Windows/)).toBeVisible();
  await page.getByLabel("Title").fill("Holiday");
  await page.getByRole("button", { name: /^Extract to/ }).click();
  await page.getByRole("option", { name: "Desktop" }).click();
  await page.getByLabel("New folder").fill("Pictures");
  const request = await requestOf(page, () => main(page, "Compress").click());
  expect(request.output).toBe("/home/mina/Documents/Documents.exe");
  expect(request.selfExtracting).toEqual({
    title: "Holiday",
    message: "",
    folder: "%Desktop%\\Pictures",
    run: null,
  });
});

test("saves choices as a preset", async ({ page }) => {
  await page.goto("/?view=create");
  const presets = page.getByRole("group", { name: "Presets" });
  await expect(presets.getByRole("button", { pressed: true })).toHaveText("As usual");
  await page.getByText("7z", { exact: true }).click();
  await page.getByRole("button", { name: /^More options/ }).click();
  await page.getByRole("button", { name: /^Method/ }).click();
  await page.getByRole("option", { name: "PPMd" }).click();
  await page.getByRole("button", { name: "Save as preset" }).click();
  await expect(panel(page).getByRole("textbox", { name: "Name" })).toBeFocused();
  await page.keyboard.type("Diaries");
  await page.keyboard.press("Enter");
  await expect(panel(page)).toHaveCount(0);
  await expect(presets.getByRole("button", { pressed: true })).toHaveText("Diaries");
  await presets.getByRole("button", { name: "Fast" }).click();
  await presets.getByRole("button", { name: "Diaries" }).click();
  await expect(page.getByRole("button", { name: /^Method/ })).toContainText("PPMd");
});

test("adds and removes files", async ({ page }) => {
  await page.goto("/?view=create");
  await expect(page.getByText("30 files, 181 MB")).toBeVisible();
  await row(page, "Report.docx").click();
  await page.keyboard.press("Delete");
  await page.keyboard.press("Delete");
  await expect(fileList(page).getByRole("row")).toHaveCount(1 + 3);
  await expect(row(page, "Slides.pptx")).toHaveCount(0);
  await page.evaluate(() => mock.drag("drop", mock.samples()));
  await expect(fileList(page).getByRole("row")).toHaveCount(1 + 5);
});

test("asks before it replaces an archive", async ({ page }) => {
  await page.goto("/?view=create&speed=50");
  await expect(name(page)).toHaveValue("Documents");
  await name(page).fill("Contracts");
  await page.keyboard.press("Enter");
  await expect(panel(page)).toHaveAccessibleName("Contracts.zip already exists");
  await page.getByRole("button", { name: "Keep both" }).click();
  await expect(page.getByRole("status")).toContainText(/^Compressed/);
});

test("refuses names the system does not allow", async ({ page }) => {
  await page.goto("/?view=create&platform=windows");
  await expect(name(page)).toBeFocused();
  await page.keyboard.type("why?");
  await expect(page.locator(".tooltip")).toContainText("A name cannot contain");
  await expect(main(page, "Compress")).toBeDisabled();
});

test("offers another folder if the disk is full", async ({ page }) => {
  await page.goto("/?view=create&speed=50&fail=job");
  await expect(name(page)).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(panel(page)).toHaveAccessibleName(/disk is full/);
  const request = await requestOf(page, () => main(page, "Choose another folder").click());
  expect(request.output).not.toContain("/Documents/Documents");
});

test("converts archives and keeps their passwords", async ({ page }) => {
  await page.goto("/?view=convert&speed=50");
  await page.getByText("7z", { exact: true }).click();
  await expect(page.getByText("3 archives to 7z")).toBeVisible();
  const request = await requestOf(page, () => main(page, "Convert").click());
  expect(request).toMatchObject({
    kind: "convert",
    destination: null,
    newPassword: { kind: "keep" },
    options: { format: "7z" },
  });
  await expect(panel(page)).toHaveAccessibleName("Contracts.zip is locked");
  await page.getByLabel("Password", { exact: true }).last().fill("moon");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status")).toContainText(/^Converted 3 archives/);
});
