import { expect, test, type Page } from "@playwright/test";
import { expectSelected, fileList, openArchive, pick, selectedRows, watchOutside } from "./window";

const tiles = (page: Page) => page.getByRole("listbox", { name: "Files" });
const tile = (page: Page, name: string) => tiles(page).getByRole("option", { name });
const selected = (page: Page) => tiles(page).getByRole("option", { selected: true });

async function showPictures(page: Page) {
  await pick(page, "Pictures");
  await expect(tiles(page)).toBeVisible();
}

test("offers thumbnails only where there are pictures", async ({ page }) => {
  await openArchive(page, "laptop");
  await expect(page.getByRole("radiogroup", { name: "View" })).toHaveCount(0);
  await openArchive(page, "photos");
  await expect(page.getByRole("radio", { name: "List" })).toBeChecked();
  await showPictures(page);
  await expect(fileList(page)).toHaveCount(0);
  await expect(tile(page, "Panorama").locator("img")).toBeVisible();
  await expect(tile(page, "Budget.xlsx").locator("img")).toHaveCount(0);
});

test("moves in all directions with the arrow keys", async ({ page }) => {
  const outside = watchOutside(page);
  await page.setViewportSize({ width: 900, height: 640 });
  await openArchive(page, "photos");
  await page.keyboard.press("F7");
  await page.keyboard.type("day 1");
  await page.keyboard.press("Enter");
  await showPictures(page);
  await tiles(page).focus();

  await page.keyboard.press("ArrowDown");
  await expect(selected(page)).toHaveAccessibleName("IMG_2031.jpg");
  await page.keyboard.press("ArrowRight");
  await expect(selected(page)).toHaveAccessibleName("IMG_2032.jpg");
  const first = (await tile(page, "IMG_2032.jpg").boundingBox())!;
  await page.keyboard.press("ArrowDown");
  const below = (await selected(page).boundingBox())!;
  expect(below.x).toBeCloseTo(first.x, 0);
  expect(below.y).toBeGreaterThan(first.y);
  await page.keyboard.press("Shift+ArrowLeft");
  await expect(selected(page)).toHaveCount(2);

  await page.keyboard.press("End");
  await expect(selected(page)).toBeInViewport();
  await page.keyboard.press("Home");
  await page.keyboard.press("Enter");
  await expect.poll(() => outside.length).toBe(1);
  expect(outside[0]).toMatch(/^open .*IMG_2031\.jpg with its program/);
});

test("changes the size and keeps the place", async ({ page }) => {
  await openArchive(page, "photos");
  await page.keyboard.type("day 1");
  await page.keyboard.press("Enter");
  await showPictures(page);
  await tiles(page).focus();
  await page.keyboard.press("PageDown");
  await page.keyboard.press("PageDown");
  await page.keyboard.press("PageDown");
  const width = async () => (await selected(page).locator("img").boundingBox())!.width;
  // A picture has no size before it is there.
  await expect.poll(width).toBeGreaterThan(0);
  const before = await width();

  await page.keyboard.press("Control+-");
  await page.keyboard.press("Control+-");
  await expect.poll(width).toBeLessThan(before);
  await expect(selected(page)).toBeInViewport();
  await page.keyboard.press("Control+0");
  await expect.poll(width).toBeCloseTo(before, 0);

  await tiles(page).hover();
  await page.keyboard.down("Control");
  await page.mouse.wheel(0, -120);
  await page.keyboard.up("Control");
  await expect.poll(width).toBeGreaterThan(before);
  await expect(selected(page)).toBeInViewport();
});

test("shows the pictures of the whole archive", async ({ page }) => {
  await openArchive(page, "photos");
  await page.getByRole("button", { name: "Images" }).click();
  await expect(page.getByText(/^Images: \d+ files in the whole archive/)).toBeVisible();
  await showPictures(page);
  const img = tile(page, "IMG_2031.jpg").locator("img");
  await expect(img).toBeVisible();
  // Only what is visible exists.
  expect(await tiles(page).getByRole("option").count()).toBeLessThan(80);
});

test("needs the password first", async ({ page }) => {
  await openArchive(page, "contracts");
  await showPictures(page);
  await expect(tile(page, "Signature.png").locator("img")).toHaveCount(0);
  await tile(page, "Signature.png").dblclick();
  await page.getByRole("textbox", { name: "Password" }).fill("moon");
  await page.keyboard.press("Enter");
  await expect(tile(page, "Signature.png").locator("img")).toBeVisible();
});

test("renames below the picture", async ({ page }) => {
  await openArchive(page, "photos", "speed=1000");
  await showPictures(page);
  await tile(page, "Panorama").click();
  await page.keyboard.press("F2");
  await page.keyboard.type("Summit");
  await page.keyboard.press("Enter");
  await expect(selected(page)).toHaveAccessibleName("Summit.jpg");
  await expect(tiles(page)).toBeFocused();
});

test("the keyboard stays with the files, whatever shows them", async ({ page }) => {
  await openArchive(page, "laptop");
  await page.keyboard.type("pic");
  await page.keyboard.press("Enter");
  // The folder has the same name.
  await page.getByRole("group", { name: "View" }).getByText("Pictures", { exact: true }).click();
  await expect(tiles(page)).toBeFocused();

  // There are no pictures in the folder around it.
  await page.keyboard.press("Backspace");
  await expect(fileList(page)).toBeFocused();
  await expectSelected(page, "Pictures");
  await page.keyboard.press("Enter");
  await expect(tiles(page)).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await expect(selected(page)).toHaveCount(1);

  await page.getByText("List", { exact: true }).click();
  await expect(fileList(page)).toBeFocused();
  await expect(selectedRows(page)).toHaveCount(1);
});

test("can switch to thumbnails on entry and keeps a manual choice while searching", async ({
  page,
}) => {
  await openArchive(page, "photos");
  await page.keyboard.press("Control+,");
  await page.getByRole("checkbox", { name: /Show thumbnails automatically/ }).check();
  await page.getByRole("button", { name: "Back", exact: true }).click();
  await expect(fileList(page)).toBeFocused();
  await page.keyboard.type("day 1");
  await page.keyboard.press("Enter");
  await expect(tiles(page)).toBeFocused();
  await pick(page, "List");
  await page.keyboard.press("Control+f");
  await page.keyboard.type("IMG");
  await page.keyboard.press("Escape");
  await expect(fileList(page)).toBeVisible();
  await expect(tiles(page)).toHaveCount(0);
});
