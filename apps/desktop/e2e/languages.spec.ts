import { expect, test } from "@playwright/test";
import { openArchive } from "./window";

test("speaks the language of the system", async ({ page }) => {
  await openArchive(page, "photos", "lang=ko-KR");
  await expect(page.locator("html")).toHaveAttribute("lang", "ko");
  await expect(page.getByRole("button", { name: "모두 풀기" })).toBeVisible();
  await expect(page.getByText("파일 133개, 0.98GB")).toBeVisible();
});

test("falls back to English", async ({ page }) => {
  await openArchive(page, "photos", "lang=tlh");
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await expect(page.getByRole("button", { name: "Extract all" })).toBeVisible();
});

test("follows the theme of the system unless one was chosen", async ({ page }) => {
  const body = page.locator("body");
  await page.emulateMedia({ colorScheme: "dark" });
  await page.goto("/");
  await expect(body).toHaveCSS("background-color", "rgb(21, 27, 41)");
  await page.goto("/?theme=light");
  await expect(body).toHaveCSS("background-color", "rgb(243, 246, 244)");
});
