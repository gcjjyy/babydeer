import { expect, test } from "@playwright/test";

const mood = (page: import("@playwright/test").Page) => page.locator("svg.fawn").first();

test("the fawn is glad when setup is done", async ({ page }) => {
  await page.goto("/?view=setup&speed=20");
  await expect(page.getByRole("radio", { name: /^English/ })).toBeFocused();
  await expect(mood(page)).toHaveAttribute("data-mood", "calm");
  for (let i = 1; i <= 6; i++) {
    await expect(page.getByText(`Question ${i} of 6`)).toBeVisible();
    await page.keyboard.press("Enter");
  }
  await page.getByRole("button", { name: "Set up Baby Deer" }).click();
  await expect(mood(page)).toHaveAttribute("data-mood", "happy");
});

test("the fawn looks up while files are over the window", async ({ page }) => {
  await page.goto("/");
  await expect(mood(page)).toHaveAttribute("data-mood", "calm");
  await page.evaluate(() => mock.drag("enter", mock.samples()));
  await expect(mood(page)).toHaveAttribute("data-mood", "curious");
  await page.evaluate(() => mock.drag("leave", []));
  await expect(mood(page)).toHaveAttribute("data-mood", "calm");
});

test("the fawn walks along with a job and rests with it", async ({ page }) => {
  await page.goto("/?archive=photos&state=working&speed=0.5");
  await expect(mood(page)).toHaveAttribute("data-mood", "calm");
  await page.getByRole("button", { name: "Pause" }).click();
  await expect(mood(page)).toHaveAttribute("data-mood", "sleepy");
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
