import { expect, test, type Page } from "@playwright/test";
import { openArchive, row, watchOutside } from "./window";

async function drag(page: Page, name: string) {
  const item = row(page, name);
  await item.hover();
  const bounds = await item.boundingBox();
  if (!bounds) throw new Error("The selected row is missing");
  await page.mouse.down();
  await page.mouse.move(bounds.x + bounds.width / 2 + 30, bounds.y + bounds.height / 2, {
    steps: 3,
  });
  await page.mouse.up();
}

test("one drag presents every selected file to the system once", async ({ page }) => {
  await openArchive(page, "photos");
  const notes = watchOutside(page);
  await row(page, "Budget.xlsx").click();
  await row(page, "Itinerary.docx").click({ modifiers: ["Control"] });
  await drag(page, "Budget.xlsx");
  expect(notes).toEqual(["drag 2 entries out of the window"]);
});

test("withholds locked files until the user unlocks and drags again", async ({ page }) => {
  await openArchive(page, "contracts");
  const notes = watchOutside(page);
  await drag(page, "Signature.png");
  await expect(page.getByRole("textbox", { name: "Password" })).toBeFocused();
  expect(notes).toHaveLength(0);
  await page.keyboard.type("moon");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("textbox", { name: "Password" })).toHaveCount(0);
  await drag(page, "Signature.png");
  expect(notes).toEqual(["drag 1 entries out of the window"]);
});
