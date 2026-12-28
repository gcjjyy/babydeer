import { expect, test } from "@playwright/test";
import { fileList, openArchive, row, status } from "./window";

test("combines size, calendar days, content and name filters", async ({ page }) => {
  await openArchive(page, "photos");
  await page.getByRole("searchbox").fill("*.txt");
  await page.getByRole("button", { name: "Search filters" }).click();
  await page.getByLabel("Contains text").fill("hiking");
  await page.getByLabel("Modified from").fill("2026-05-13");
  await page.getByLabel("Modified through").fill("2026-05-14");
  await page.getByLabel("Minimum size").fill("612");
  await page.getByLabel("Maximum size").fill("612");
  await page.getByRole("button", { name: "Search", exact: true }).click();
  await expect(row(page, "Packing list.txt")).toBeVisible();
  await expect(status(page, "1 result")).toBeVisible();
  await page.getByLabel("Minimum size").fill("613");
  await page.getByLabel("Maximum size").fill("614");
  await page.getByRole("button", { name: "Search", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Nothing found" })).toBeVisible();
  await fileList(page).getByRole("button", { name: "Show all files" }).click();
  await expect(row(page, "Day 1 Seongsan")).toBeVisible();
});

test("more results can be reached without changing the search", async ({ page }) => {
  await openArchive(page, "huge");
  await page.getByRole("searchbox").fill("*.csv");
  await expect(status(page, "10,000 results")).toBeVisible();
  await page.getByRole("button", { name: "Show more results" }).click();
  await expect(status(page, "20,000 results")).toBeVisible();
});

test("marks a long text preview and shows documents as plain text", async ({ page }) => {
  await openArchive(page, "photos");
  await row(page, "Itinerary.docx").click();
  await expect(page.getByRole("complementary").locator("pre")).toBeVisible();
  await row(page, "Boarding passes.pdf").click();
  await expect(page.getByRole("complementary").locator("pre")).toContainText("Boarding passes");
  await openArchive(page, "laptop");
  await page.getByRole("searchbox").fill("dataset.json");
  await row(page, "dataset.json").click();
  await expect(page.getByText("Only the beginning of this file is shown.")).toBeVisible();
});
