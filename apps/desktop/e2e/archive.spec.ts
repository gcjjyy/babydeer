import { expect, test } from "@playwright/test";
import {
  expectSelected,
  fileList,
  openArchive,
  panel,
  row,
  selectedRows,
  status,
  watchOutside,
} from "./window";

test("walks through folders with the keyboard", async ({ page }) => {
  await openArchive(page, "photos");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expectSelected(page, "Day 2 Hallasan");

  await page.keyboard.press("Enter");
  await expect(row(page, "IMG_2071.jpg")).toBeVisible();
  await expect(page.getByRole("button", { name: "Day 2 Hallasan" })).toHaveAttribute(
    "aria-current",
    "location",
  );
  await expect(fileList(page)).toBeFocused();

  // The folder one comes from is selected.
  await page.keyboard.press("Backspace");
  await expectSelected(page, "Day 2 Hallasan");
});

test("goes to any folder of the path", async ({ page }) => {
  await openArchive(page, "source", "state=deep");
  await expect(row(page, "cache.rs")).toBeVisible();
  await page.getByRole("navigation").getByRole("button", { name: "src" }).click();
  await expect(row(page, "render")).toBeVisible();
  await expect(row(page, "cache.rs")).toHaveCount(0);
});

test("selects like a file manager", async ({ page }) => {
  await openArchive(page, "photos");
  await row(page, "Budget.xlsx").click();
  await row(page, "Itinerary.docx").click({ modifiers: ["Shift"] });
  await expect(selectedRows(page)).toHaveCount(4);
  await row(page, "Hotel booking.pdf").click({ modifiers: ["Control"] });
  await expect(selectedRows(page)).toHaveCount(3);
  await expect(page.getByRole("button", { name: "Extract 3 files" })).toBeVisible();

  await page.keyboard.press("Control+a");
  // Folders count with everything in them.
  await expect(page.getByRole("button", { name: "Extract 133 files" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(selectedRows(page)).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Extract all" })).toBeVisible();
});

test("extends and shrinks a selection with Shift and the arrows", async ({ page }) => {
  await openArchive(page, "photos");
  await page.keyboard.press("End");
  for (let i = 0; i < 3; i++) await page.keyboard.press("Shift+ArrowUp");
  await page.keyboard.press("Shift+ArrowDown");
  await expect(selectedRows(page)).toHaveCount(3);
});

test("the keyboard stays in the list, whatever is clicked", async ({ page }) => {
  await openArchive(page, "photos");
  await row(page, "Day 1 Seongsan").dblclick();
  await expect(row(page, "IMG_2031.jpg")).toBeVisible();
  await page.getByRole("button", { name: "Jeju trip.zip" }).click();
  await expect(row(page, "Day 1 Seongsan")).toBeVisible();
  await expect(fileList(page)).toBeFocused();

  await page.getByRole("button", { name: /^Images/ }).click();
  await expect(row(page, "IMG_2031.jpg")).toBeVisible();
  await expect(fileList(page)).toBeFocused();
  await page.getByRole("button", { name: "Show all files" }).click();
  await expect(row(page, "Day 1 Seongsan")).toBeVisible();
  await expect(fileList(page)).toBeFocused();

  await page.getByRole("complementary").click({ position: { x: 100, y: 400 } });
  await expect(fileList(page)).toBeFocused();
  await page.getByRole("button", { name: "Preview" }).click();
  await expect(page.getByRole("complementary")).toHaveCount(0);
  await expect(fileList(page)).toBeFocused();
});

test("jumps to a name that is typed", async ({ page }) => {
  await openArchive(page, "photos");
  await page.keyboard.type("pa");
  await expectSelected(page, "Packing list.txt");
  await openArchive(page, "photos", "lang=ko");
  // The first consonant is enough.
  await fileList(page).dispatchEvent("keydown", { key: "ㅈ", code: "KeyW" });
  await expectSelected(page, "준비물.txt");
});

test("sorts by a column and keeps folders on top", async ({ page }) => {
  await openArchive(page, "photos");
  const size = page.getByRole("columnheader", { name: "Size" });
  await size.click();
  await expect(size).toHaveAttribute("aria-sort", "descending");
  const rows = fileList(page).getByRole("row");
  await expect(rows.nth(1)).toContainText("Day 2 Hallasan");
  await expect(rows.nth(4)).toContainText("0231.jpg");
  await size.click();
  await expect(rows.nth(1)).toContainText("Day 1 Seongsan");
  await expect(rows.nth(4)).toContainText("Packing list.txt");
});

test("searches while typing and goes on with the results", async ({ page }) => {
  await openArchive(page, "photos");
  await page.keyboard.press("Control+f");
  await page.keyboard.type("IMG_21");
  await expect(status(page, "60 results for “IMG_21”")).toBeVisible();
  await expect(page.getByRole("button", { name: "Extract 60 files" })).toBeEnabled();

  await page.keyboard.press("ArrowDown");
  await expect(fileList(page)).toBeFocused();
  await expectSelected(page, "IMG_2100.jpg");
  await page.keyboard.press("Escape");
  await expect(row(page, "Day 1 Seongsan")).toBeVisible();
  await expect(page.getByRole("searchbox")).toHaveValue("");
});

test("says so if nothing is found and offers a way back", async ({ page }) => {
  await openArchive(page, "photos");
  await page.getByRole("searchbox").fill("invoice");
  await expect(page.getByRole("heading", { name: "Nothing found" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Extract 0 files" })).toBeDisabled();
  await fileList(page).getByRole("button", { name: "Show all files" }).click();
  await expect(row(page, "Day 1 Seongsan")).toBeVisible();
});

test("shows only one kind of files, from the whole archive", async ({ page }) => {
  await openArchive(page, "photos");
  const legend = page.getByRole("list", { name: "What is inside" });
  const video = legend.getByRole("button", { name: /^Video/ });
  await video.click();
  await expect(video).toHaveAttribute("aria-pressed", "true");
  await expect(status(page, "Video: 3 files in the whole archive")).toBeVisible();
  await expect(row(page, "MOV_")).toHaveCount(3);

  // From a result to the folder it is in.
  await row(page, "MOV_2083.mp4").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Show in its folder" }).click();
  await expectSelected(page, "MOV_2083.mp4");
  await expect(row(page, "IMG_2122.jpg")).toBeVisible();
  await expect(video).toHaveAttribute("aria-pressed", "false");
});

test("renames in place and refuses impossible names", async ({ page }) => {
  await openArchive(page, "photos", "speed=1000");
  await row(page, "Budget.xlsx").click();
  await page.keyboard.press("F2");
  const field = page.getByRole("textbox", { name: "New name" });
  await expect(field).toBeFocused();
  // Only the part before the extension is selected.
  await page.keyboard.type("Costs");
  await expect(field).toHaveValue("Costs.xlsx");

  await field.fill("Packing list.txt");
  await expect(page.getByRole("alert")).toHaveText("There is already something with this name");
  await page.keyboard.press("Enter");
  await expect(field).toBeVisible();
  await field.fill("Costs/2026.xlsx");
  await expect(page.getByRole("alert")).toHaveText("A name cannot contain / or \\");

  await field.fill("Costs 2026.xlsx");
  await page.keyboard.press("Enter");
  await expectSelected(page, "Costs 2026.xlsx");
  await expect(row(page, "Budget.xlsx")).toHaveCount(0);
  await expect(fileList(page)).toBeFocused();
});

test("deletes only after asking", async ({ page }) => {
  await openArchive(page, "photos", "speed=1000");
  await row(page, "Budget.xlsx").click();
  await page.keyboard.press("Delete");
  await expect(panel(page)).toHaveAccessibleName("Delete Budget.xlsx?");
  await page.keyboard.press("Escape");
  await expect(row(page, "Budget.xlsx")).toBeVisible();
  await expect(fileList(page)).toBeFocused();

  await page.keyboard.press("Delete");
  await page.getByRole("button", { name: "Delete 1 file" }).click();
  await expect(row(page, "Budget.xlsx")).toHaveCount(0);
  await expect(status(page, "Deleted 1 file")).toBeVisible();
});

test("keeps the place in a long list while files are deleted", async ({ page }) => {
  await openArchive(page, "scans", "speed=1000");
  await page.keyboard.press("End");
  await page.keyboard.press("Delete");
  await page.getByRole("button", { name: "Delete 1 file" }).click();
  await expect(row(page, "IMG_0064.jpg")).toHaveCount(0);
  await expect(row(page, "IMG_0063.jpg")).toBeInViewport();

  // A new order is read from the top, unless there is a selection to keep in view.
  await page.getByRole("columnheader", { name: "Size" }).click();
  await expect(fileList(page)).toHaveJSProperty("scrollTop", 0);
  await page.keyboard.press("End");
  const smallest = await selectedRows(page).textContent();
  await page.getByRole("columnheader", { name: "Name" }).click();
  await expect(selectedRows(page)).toHaveText([smallest!]);
  await expect(selectedRows(page)).toBeInViewport();
});

test("is where it was after a look at the settings", async ({ page }) => {
  await openArchive(page, "scans");
  await fileList(page).evaluate((list) => list.scrollTo(0, 500));
  await expect(row(page, "IMG_0020.jpg")).toBeInViewport();
  await page.keyboard.press("Control+,");
  await expect(fileList(page)).toHaveCount(0);
  await page.getByRole("button", { name: "Back" }).click();
  await expect(fileList(page)).toHaveJSProperty("scrollTop", 500);
});

test("adds files to the folder they are dropped on", async ({ page }) => {
  await openArchive(page, "photos", "speed=1000");
  const { x, y } = (await row(page, "Day 3 Udo").boundingBox())!;
  await page.evaluate(
    ([x, y]) => mock.drag("over", mock.samples().slice(1), x!, y!),
    [x + 40, y + 10],
  );
  await expect(page.getByText("Add 4 files to Day 3 Udo")).toBeVisible();
  await page.evaluate(
    ([x, y]) => mock.drag("drop", mock.samples().slice(1), x!, y!),
    [x + 40, y + 10],
  );
  await expect(page.getByText("Added 4 files")).toBeVisible();
  await row(page, "Day 3 Udo").dblclick();
  await expect(row(page, "Day 3 Udo")).toHaveCount(0);
  await page.keyboard.type("report");
  await expectSelected(page, "Report.docx");
});

test("adds a folder and lets the user name it", async ({ page }) => {
  await openArchive(page, "photos", "speed=1000");
  await page.getByRole("button", { name: "Add" }).click();
  await page.getByRole("menuitem", { name: "New folder" }).click();
  await expect(page.getByRole("textbox", { name: "New name" })).toHaveValue("New folder");
  await page.keyboard.type("Tickets");
  await page.keyboard.press("Enter");
  await expectSelected(page, "Tickets");
});

test("has a menu for the selection that works without a mouse", async ({ page }) => {
  const outside = watchOutside(page);
  await openArchive(page, "photos");
  await page.keyboard.type("bud");
  await page.keyboard.press("Shift+F10");
  const menu = page.getByRole("menu");
  await expect(menu.getByRole("menuitem", { name: "Open" })).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(menu.getByRole("menuitem", { name: "Delete" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(fileList(page)).toBeFocused();

  await page.keyboard.press("ContextMenu");
  await page.keyboard.press("Enter");
  expect(outside).toEqual(["open Budget.xlsx with its program"]);
});

test("remembers which columns are shown", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await openArchive(page, "photos");
  const checksum = page.getByRole("columnheader", { name: "Checksum" });
  await expect(checksum).toHaveCount(0);
  await page.getByRole("columnheader", { name: "Name" }).click({ button: "right" });
  await page.getByRole("menuitemcheckbox", { name: "Checksum" }).click();
  await expect(checksum).toBeVisible();
  await page.reload();
  await expect(checksum).toBeVisible();
});

test("lets the user correct a wrong encoding of names", async ({ page }) => {
  await openArchive(page, "old");
  await expect(page.getByText("File names were read as Korean (CP949).")).toBeVisible();
  await page.getByRole("button", { name: "Change" }).click();
  await expect(page.getByRole("button", { name: "Korean (CP949)" })).toBeFocused();
  await page.getByRole("button", { name: /Japanese \(CP932\)/ }).click();
  await expect(panel(page)).toHaveCount(0);
  await expect(row(page, "연락처.xls")).toHaveCount(0);

  await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitem", { name: "Encoding of file names" }).click();
  await page.getByRole("button", { name: "Other encoding" }).click();
  await page.getByRole("menuitemradio", { name: "Korean (CP949)" }).click();
  await expect(row(page, "연락처.xls")).toBeVisible();
});

test("shows what is in a file", async ({ page }) => {
  await openArchive(page, "photos");
  const preview = page.getByRole("complementary", { name: "Preview" });
  await expect(preview).toContainText("Photos of our three days");
  await row(page, "Packing list.txt").click();
  await expect(preview).toContainText("Hiking boots for Hallasan");
  await row(page, "0231.jpg").click();
  await expect(preview.locator("img")).toBeVisible();
  await row(page, "Road song.mp3").click();
  await expect(preview.getByRole("button", { name: "Play" })).toBeVisible();
  await expect(preview.getByText("0:00 / 0:02")).toBeVisible();

  await page.keyboard.press("F7");
  await expect(preview).toHaveCount(0);
  await page.reload();
  await expect(preview).toHaveCount(0);
});

test("asks for the password when an encrypted file is opened", async ({ page }) => {
  const outside = watchOutside(page);
  await openArchive(page, "contracts");
  await page.keyboard.type("sig");
  await page.keyboard.press("Enter");
  const password = page.getByRole("textbox", { name: "Password" });
  await expect(password).toBeFocused();
  await page.keyboard.type("sun");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("alert")).toContainText("This password is wrong.");
  // It is still there and selected, so typing replaces it.
  await expect(password).toHaveValue("sun");
  await page.keyboard.type("moon");
  await page.keyboard.press("Enter");
  await expect(panel(page)).toHaveCount(0);
  expect(outside).toEqual(["open Signature.png with its program"]);
  await expect(page.getByRole("complementary").locator("img")).toBeVisible();
});

test("opens an archive with encrypted names after the password", async ({ page }) => {
  await page.goto("/?archive=locked");
  await expect(panel(page)).toHaveAccessibleName("Tax return 2025.7z is locked");
  await expect(fileList(page)).toHaveCount(0);
  await page.getByRole("textbox", { name: "Password" }).fill("moon");
  await page.keyboard.press("Enter");
  await expect(row(page, "Donations.pdf")).toBeVisible();
  await expect(fileList(page)).toBeFocused();
});

test("leaves a locked archive with Escape, wherever the keyboard is", async ({ page }) => {
  await page.goto("/?archive=locked");
  await expect(panel(page)).toBeVisible();
  await page.getByRole("button", { name: "More actions" }).focus();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("button", { name: "Open archive" })).toBeVisible();
});

test("says what is wrong with a file that is no archive", async ({ page }) => {
  await page.goto("/?archive=broken");
  await expect(panel(page)).toHaveAccessibleName(/not an archive/);
  await page.getByRole("button", { name: "Open another archive" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveAccessibleName("Jeju trip.zip");
});

test("saves a file that was edited in another program", async ({ page }) => {
  await openArchive(page, "photos", "speed=1000");
  await page.evaluate(() => mock.changeEntry(1, "Itinerary.docx"));
  await expect(page.getByText("Itinerary.docx was changed in another program.")).toBeVisible();
  await page.getByRole("button", { name: "Save in the archive" }).click();
  await expect(page.getByText("Saved Itinerary.docx in the archive")).toBeVisible();

  // Both were opened from the archive as it was before the last change.
  await page.evaluate(() => mock.changeEntry(1, "Itinerary.docx"));
  await page.evaluate(() => mock.changeEntry(1, "Budget.xlsx"));
  await expect(page.getByText("2 files were changed in other programs.")).toBeVisible();
  await page.getByRole("button", { name: "Save in the archive" }).click();
  await expect(page.getByText("Saved 2 files in the archive")).toBeVisible();
});
