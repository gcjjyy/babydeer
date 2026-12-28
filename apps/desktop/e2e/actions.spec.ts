import { expect, test } from "@playwright/test";
import {
  expectSelected,
  fileList,
  openArchive,
  panel,
  pick,
  row,
  selectedRows,
  status,
  watchOutside,
} from "./window";

test("copies files for the file manager and pastes others", async ({ page }) => {
  const outside = watchOutside(page);
  await openArchive(page, "photos", "speed=1000");
  await page.keyboard.press("Control+c");
  await page.keyboard.type("bud");
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("Control+c");
  await expect(status(page, "Copied")).toBeVisible();
  // Nothing was selected the first time.
  expect(outside).toEqual(["put 2 entries on the clipboard"]);

  await page.evaluate(() => mock.copy(["/home/mina/Desktop/Receipt.pdf"]));
  await page.keyboard.press("Control+v");
  await expect(page.getByText("Added 1 file")).toBeVisible();
  await expectSelected(page, "Receipt.pdf");

  await page.evaluate(() => mock.copy([]));
  await page.keyboard.press("Control+v");
  await expect(page.getByText("No files have been copied yet")).toBeVisible();
  await page.keyboard.press("ArrowDown");
  await expect(page.getByText("No files have been copied yet")).toHaveCount(0);
});

test("copies and pastes text in the search field", async ({ page }) => {
  await openArchive(page, "photos");
  await page.keyboard.press("Control+f");
  await page.keyboard.type("budget");
  await expect(selectedRows(page)).toHaveCount(0);
  await page.keyboard.press("Control+a");
  await page.keyboard.press("Control+c");
  await page.keyboard.press("Control+v");
  expect(await page.evaluate(() => mock.requests.length)).toBe(0);
});

test("copies and pastes for the menu of a Mac, which takes the keys", async ({ page }) => {
  await openArchive(page, "photos", "speed=1000&platform=macos");
  const ask = (name: string) =>
    page.evaluate((name) => {
      return !document.dispatchEvent(new Event(name, { cancelable: true }));
    }, name);
  await page.keyboard.type("bud");
  expect(await ask("beforecopy")).toBe(true);
  await ask("copy");
  await expect(status(page, "Copied 1 file")).toBeVisible();
  await page.evaluate(() => mock.copy(["/home/mina/Desktop/Receipt.pdf"]));
  await ask("paste");
  await expect(status(page, "Added 1 file")).toBeVisible();

  await page.getByRole("searchbox").focus();
  expect(await ask("beforecopy")).toBe(false);
  expect(await ask("paste")).toBe(false);
});

test("copies the names as text", async ({ page }) => {
  const outside = watchOutside(page);
  await openArchive(page, "photos");
  await page.keyboard.type("bud");
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("Shift+F10");
  await page.getByRole("menuitem", { name: "Copy names" }).click();
  await expect(page.getByText("2 names copied")).toBeVisible();
  expect(outside).toEqual(['copy "Budget.xlsx\\nHallasan trail.gpx"']);
});

test("sets a password, changes and removes it", async ({ page }) => {
  await openArchive(page, "photos", "speed=1000");
  const choose = async (action: string) => {
    await page.getByRole("button", { name: "More actions" }).click();
    await page.getByRole("menuitem", { name: action }).click();
    await expect(panel(page)).toHaveAccessibleName(action);
  };
  const field = page.getByRole("textbox", { name: "New password" });

  await choose("Set password");
  await expect(field).toBeFocused();
  await expect(panel(page).getByRole("button", { name: "Set password" })).toBeDisabled();
  await page.keyboard.type("four lamps under the bridge");
  await expect(panel(page)).toContainText("Hard to guess, even for experts.");
  await page.keyboard.press("Enter");
  await expect(page.getByText("Saved with the new password")).toBeVisible();
  // Whoever has set the password need not type it again.
  await expect(row(page, "Budget.xlsx").getByLabel("Encrypted")).toHaveCount(0);

  await choose("Change password");
  await pick(page, "None");
  await expect(field).toHaveCount(0);
  await panel(page).getByRole("button", { name: "Remove password" }).click();
  await expect(page.getByText("Removed the password")).toBeVisible();
  const changes = await page.evaluate(() =>
    mock.requests.map((request) => request.kind === "edit" && request.change),
  );
  expect(changes).toEqual([
    {
      kind: "password",
      password: "four lamps under the bridge",
      cipher: null,
      encryptNames: false,
    },
    { kind: "password", password: null, cipher: null, encryptNames: false },
  ]);
});

test("asks for the old password before there can be a new one", async ({ page }) => {
  await openArchive(page, "contracts", "speed=1000");
  await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitem", { name: "Change password" }).click();
  await expect(panel(page)).toHaveAccessibleName("Contracts.zip is locked");
  await page.keyboard.type("moon");
  await page.keyboard.press("Enter");
  await expect(panel(page)).toHaveAccessibleName("Change password");
  await page.keyboard.type("sun");
  await page.keyboard.press("Enter");
  await expect(page.getByText("Saved with the new password")).toBeVisible();
});

test("calculates checksums of the selected files", async ({ page }) => {
  await openArchive(page, "photos", "speed=1000");
  await page.keyboard.type("bud");
  await page.keyboard.press("Shift+F10");
  await page.getByRole("menuitem", { name: "Checksums" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveAccessibleName(/Jeju trip\.zip/);
  await expect(fileList(page).getByRole("row")).toHaveCount(2);
  await expect(row(page, "Budget.xlsx")).toBeVisible();
  await page.getByRole("button", { name: "Back" }).click();
  await expectSelected(page, "Budget.xlsx");
});

test("starts a program only after saying what it is", async ({ page }) => {
  const outside = watchOutside(page);
  await openArchive(page, "inner", "speed=1000");
  await row(page, "Invoice_2021").dblclick();
  await expect(panel(page)).toContainText(".exe");
  await expect(panel(page)).toContainText("common trick");
  await page.keyboard.press("Escape");
  await expect(panel(page)).toHaveCount(0);
  expect(outside).toEqual([]);

  await page.keyboard.press("Enter");
  await panel(page).getByRole("button", { name: "Run anyway" }).click();
  await expect.poll(() => outside).toEqual([expect.stringMatching(/^open Invoice_2021/)]);
  await expect(panel(page)).toHaveCount(0);

  await page.keyboard.press("Enter");
  await panel(page).getByRole("button", { name: "Extract everything" }).click();
  await panel(page).getByText("Extract anyway").click();
  await panel(page).getByRole("button", { name: "Continue" }).click();
  await expect(page.getByText(/^Extracted 7 files/)).toBeVisible();
});
