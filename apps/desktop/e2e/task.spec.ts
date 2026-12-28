import { expect, test, type Page } from "@playwright/test";
import { panel, watchOutside } from "./window";

test.use({ viewport: { width: 480, height: 168 } });

/** What the interface asked the window to be, in pixels. */
const height = (page: Page) => page.evaluate(() => parseFloat(document.body.style.height));

test("closes itself after success", async ({ page }) => {
  const outside = watchOutside(page);
  await page.goto("/?view=task&archive=photos&speed=20");
  await expect(page.getByRole("heading")).toHaveAccessibleName("Jeju trip.zip");
  await expect(page.getByRole("progressbar", { name: "Extracting" })).toBeVisible();
  await expect(page.getByRole("status")).toContainText(/^Extracted/);
  await expect.poll(() => outside).toEqual(["close the window"]);
});

test("stays as long as somebody is looking", async ({ page }) => {
  const outside = watchOutside(page);
  await page.goto("/?view=task&task=create&speed=50");
  await expect(page.getByRole("progressbar", { name: "Compressing" })).toBeVisible();
  await page.mouse.move(200, 20);
  await expect(page.getByRole("status")).toContainText(/^Compressed/);
  await page.waitForTimeout(2200);
  await page.getByRole("button", { name: "Show in folder" }).click();
  expect(outside).toEqual([expect.stringMatching(/^show .*Documents\.zip/)]);
  await page.evaluate(() => document.dispatchEvent(new PointerEvent("pointerleave")));
  await expect.poll(() => outside.at(-1)).toBe("close the window");
});

test("grows for a question", async ({ page }) => {
  await page.goto("/?view=task&archive=photos&state=conflict&speed=20");
  await expect(panel(page)).toHaveAccessibleName(/already exists here$/);
  await expect.poll(() => height(page)).toBeGreaterThan(260);
  // Title, strip and numbers stay visible above it.
  await expect.poll(async () => (await panel(page).boundingBox())!.y).toBeCloseTo(100, 0);
  await page.getByLabel("Do the same for all other files").check();
  await page.getByRole("button", { name: "Keep both" }).click();
  await expect.poll(() => height(page)).toBe(168);
});

test("stays with an explanation after a failure", async ({ page }) => {
  const outside = watchOutside(page);
  await page.goto("/?view=task&archive=photos&fail=job&speed=50");
  await expect(panel(page)).toHaveAccessibleName(/disk is full/);
  await page.waitForTimeout(2000);
  expect(outside).toEqual([]);
  await panel(page).getByRole("button", { name: "Close" }).click();
  await expect.poll(() => outside).toEqual(["close the window"]);
});

test("names the archive it is at if there are several", async ({ page }) => {
  await page.goto("/?view=task&task=test&speed=0.5");
  await expect(page.getByRole("heading")).toHaveAccessibleName("Jeju trip.zip (1 of 2)");
  await page.getByRole("button", { name: "Cancel" }).click();
});
