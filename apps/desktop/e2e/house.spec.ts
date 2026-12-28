import { expect, test } from "@playwright/test";

test("the house fills in with the answers and lights up only after setup", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/?view=setup&speed=20");
  await expect(page.getByRole("radio", { name: /^English/ })).toBeFocused();
  const house = page.locator(".picture svg");
  const seams = house.locator(".unfinished");
  await expect(seams).toHaveCount(6);
  for (let remaining = 5; remaining >= 0; remaining--) {
    await page.keyboard.press("Enter");
    await expect(seams).toHaveCount(remaining);
  }
  await expect(house.locator(".light")).toHaveCount(0);
  await page.getByRole("button", { name: "Set up Baby Deer" }).click();
  await expect(house.locator(".light")).toBeVisible();
});

test("the roof changes colour as soon as the compression format is chosen", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/?view=setup&speed=20");
  await expect(page.getByRole("radio", { name: /^English/ })).toBeFocused();
  const roof = page.locator(".picture svg [fill='var(--tile)']");
  const before = await roof.evaluate((element) => getComputedStyle(element).fill);
  for (let i = 1; i <= 5; i++) {
    await expect(page.getByText(`Question ${i} of 6`)).toBeVisible();
    await expect(roof).toHaveCSS("fill", before);
    await page.keyboard.press("Enter");
  }
  await expect(roof).not.toHaveCSS("fill", before);
});

test("the setup menu shows long translations in a small window", async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 440 });
  await page.goto("/?view=setup&lang=de&speed=20");
  for (let i = 1; i <= 3; i++) {
    await expect(page.getByText(`Frage ${i} von 6`)).toBeVisible();
    await page.keyboard.press("Enter");
  }
  const lines = page.locator(".pictures li .text");
  await expect(lines.first()).toBeVisible();
  expect(
    await lines.evaluateAll((items) => items.every((e) => e.scrollWidth <= e.clientWidth)),
  ).toBe(true);
});
