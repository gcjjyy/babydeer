import { expect, test, type Page } from "@playwright/test";
import { fileList, openArchive, row, selectedRows, status } from "./window";

const tree = (page: Page) => page.getByRole("tree", { name: "Folders" });
const folder = (page: Page, name: string) => tree(page).getByRole("treeitem", { name });

test("shows all folders at the left and remembers that", async ({ page }) => {
  await openArchive(page, "photos");
  await expect(tree(page)).toHaveCount(0);
  await page.keyboard.press("F8");
  await expect(tree(page).getByRole("treeitem")).toHaveText([
    /Jeju trip\.zip/,
    /Day 1 Seongsan/,
    /Day 2 Hallasan/,
    /Day 3 Udo/,
  ]);
  await expect(folder(page, "Jeju trip.zip")).toHaveAttribute("aria-selected", "true");
  await page.reload();
  await expect(tree(page)).toBeVisible();
  await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitemcheckbox", { name: "Show folders", checked: true }).click();
  await expect(tree(page)).toHaveCount(0);
});

test("follows the list, and the list follows it", async ({ page }) => {
  await openArchive(page, "laptop");
  await page.keyboard.press("F8");
  await page.keyboard.press("ArrowDown");
  const name = (await selectedRows(page).getByRole("gridcell").first().textContent())!;
  await page.keyboard.press("Enter");
  const here = tree(page).getByRole("treeitem", { selected: true });
  await expect(here).toHaveCount(1);
  expect(name).toContain((await here.textContent())!.trim());

  await folder(page, "Old laptop.7z").click();
  // At the top, the title of the window says where that is.
  await expect(page.getByRole("navigation")).toHaveCount(0);
  await expect(fileList(page)).toContainText(name.trim());
});

test("works with the keyboard alone", async ({ page }) => {
  await openArchive(page, "photos");
  await page.keyboard.press("F8");
  await expect(tree(page).getByRole("treeitem")).toHaveCount(4);
  await page.keyboard.press("Shift+Tab");
  await expect(tree(page)).toBeFocused();

  await page.keyboard.press("ArrowDown");
  await expect(row(page, "IMG_2031.jpg")).toBeVisible();
  await expect(tree(page)).toBeFocused();
  await page.keyboard.type("day 3");
  await expect(folder(page, "Day 3 Udo")).toHaveAttribute("aria-selected", "true");

  await page.keyboard.press("ArrowLeft");
  await expect(folder(page, "Jeju trip.zip")).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("ArrowLeft");
  await expect(tree(page).getByRole("treeitem")).toHaveCount(1);
  await page.keyboard.press("ArrowRight");
  await expect(tree(page).getByRole("treeitem")).toHaveCount(4);

  await page.keyboard.press("End");
  await page.keyboard.press("Enter");
  await expect(fileList(page)).toBeFocused();
  await expect(page.getByRole("navigation")).toContainText("Day 3 Udo");

  await page.keyboard.press("Shift+Tab");
  await expect(tree(page)).toBeFocused();
  await page.keyboard.press("F8");
  await expect(tree(page)).toHaveCount(0);
  await expect(fileList(page)).toBeFocused();
});

test("takes files that are dropped on a folder", async ({ page }) => {
  await openArchive(page, "photos", "speed=1000");
  await page.keyboard.press("F8");
  const { x, y } = (await folder(page, "Day 2 Hallasan").boundingBox())!;
  const point = [x + 60, y + 10] as const;
  await page.evaluate(([x, y]) => mock.drag("over", mock.samples().slice(1), x, y), point);
  await expect(page.getByText("Add 4 files to Day 2 Hallasan")).toBeVisible();
  await page.evaluate(([x, y]) => mock.drag("drop", mock.samples().slice(1), x, y), point);
  await expect(page.getByText("Added 4 files")).toBeVisible();
});

test("shows a new folder at once", async ({ page }) => {
  await openArchive(page, "photos", "speed=1000");
  await page.keyboard.press("F8");
  await page.getByRole("button", { name: "Add" }).click();
  await page.getByRole("menuitem", { name: "New folder" }).click();
  await expect(page.getByRole("textbox", { name: "New name" })).toBeFocused();
  await page.keyboard.type("Tickets");
  await page.keyboard.press("Enter");
  await expect(folder(page, "Tickets")).toBeVisible();
});

test("says what an archive inside another one is in", async ({ page }) => {
  await openArchive(page, "inner");
  const path = page.getByRole("navigation");
  await expect(path).toHaveText(/Old laptop\.7z\s*drivers\.zip/);
  await expect(path.getByRole("button")).toHaveCount(1);
  await expect(page.getByRole("button", { name: "Add" })).toHaveCount(0);
  await page.keyboard.press("Control+v");
  await expect(status(page, "An archive inside another one cannot be changed")).toBeVisible();
  await page.getByRole("button", { name: "More actions" }).click();
  await expect(page.getByRole("menuitem", { name: "Delete archive" })).toBeDisabled();
});
