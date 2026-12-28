import { expect, test } from "@playwright/test";
import { fileList, row, watchOutside } from "./window";

test("calculates, copies and compares checksums", async ({ page }) => {
  const outside = watchOutside(page);
  await page.goto("/?view=hash&speed=50");
  await expect(page.getByRole("status").last()).toContainText(
    "Calculated the checksums of 5 files",
  );
  await expect(fileList(page).getByRole("columnheader")).toHaveText(["File", "SHA-256"]);

  const value = row(page, "Report.docx").getByRole("button");
  const checksum = (await value.locator(".visually-hidden").last().textContent())!;
  expect(checksum).toMatch(/^[0-9a-f]{64}$/);
  await value.click();
  await expect(page.locator(".tooltip")).toHaveText("Copied");
  expect(outside).toEqual([`copy "${checksum}"`]);

  await page.getByLabel("Compare with").fill(`${checksum.toUpperCase()}  setup.exe`);
  await expect(page.getByText("Same as Report.docx")).toBeVisible();
  await expect(row(page, "Report.docx")).toContainText("Matches");
});

test("tries other algorithms for a checksum of another length", async ({ page }) => {
  await page.goto("/?view=hash&speed=50");
  await expect(row(page, "Report.docx")).toBeVisible();
  await page.getByLabel("Compare with").fill("d41d8cd98f00b204e9800998ecf8427e");
  await expect(fileList(page).getByRole("columnheader")).toHaveText(["File", "SHA-256", "MD5"]);
  await expect(page.getByText("No file has this checksum")).toBeVisible();
  await page.getByLabel("Compare with").fill("hello");
  await expect(page.getByText("This is not a checksum")).toBeVisible();
});

test("checks the files a list of checksums names", async ({ page }) => {
  await page.goto("/?view=hash&state=list&speed=50&fail=verify");
  await expect(page.getByText("2 files are not as they should be")).toBeVisible();
  // Whatever is wrong comes first.
  await expect(fileList(page).getByRole("row").nth(1)).toContainText("Different");
  await expect(fileList(page).getByRole("row").nth(2)).toContainText("Missing");
  await expect(row(page, "CHANGELOG.md")).toContainText("As it should be");
});
