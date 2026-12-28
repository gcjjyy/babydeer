import { expect, test } from "@playwright/test";
import { fileList, openArchive, row, selectedRows, status } from "./window";

test("a folder with 200 000 files", async ({ page }) => {
  await openArchive(page, "huge");
  const rows = fileList(page).getByRole("row");
  await expect(fileList(page)).toHaveAttribute("aria-rowcount", "200001");
  // Only what is visible exists.
  expect(await rows.count()).toBeLessThan(60);

  await page.keyboard.press("End");
  await expect(selectedRows(page)).toHaveAttribute("aria-rowindex", "200001");
  await expect(selectedRows(page)).toBeInViewport();
  await page.keyboard.press("PageUp");
  await expect(selectedRows(page)).toBeInViewport();

  await page.keyboard.press("Control+a");
  await expect(page.getByRole("button", { name: "Extract 200,000 files" })).toBeVisible();

  await page.getByRole("searchbox").fill("2026-03-01_0700");
  await expect(status(page, "results for “2026-03-01_0700”")).toBeVisible();
  await expect(row(page, "station-01_2026-03-01_0700.csv")).toBeVisible();

  // Sorting right away does not get in the way of the files that are being loaded.
  await page.keyboard.press("Escape");
  const size = page.getByRole("columnheader", { name: "Size" });
  await size.click();
  const all = { timeout: 30_000 };
  await expect(fileList(page)).toHaveAttribute("aria-rowcount", "200001", all);
  await expect(size).toHaveAttribute("aria-sort", "descending");
});
