/** Opening the interface in a certain state, and finding things in it. */
import { expect, test, type Locator, type Page } from "@playwright/test";
import type { MockBackend } from "../src/lib/api/mock";

declare global {
  /** Only in the page, for `page.evaluate`. */
  var mock: MockBackend;
}

/** Opens an archive of the mock backend and waits until its files are there. */
export async function openArchive(page: Page, archive: string, parameters = ""): Promise<void> {
  // This fixture generates 200,000 readings before any rows can appear.
  const large = archive === "huge";
  if (large) test.slow();
  await page.goto(`/?archive=${archive}&${parameters}`);
  await expect(fileList(page)).toBeFocused(large ? { timeout: 30_000 } : undefined);
}

export function fileList(page: Page): Locator {
  return page.getByRole("grid");
}

export function row(page: Page, name: string): Locator {
  return fileList(page).getByRole("row").filter({ hasText: name });
}

export function selectedRows(page: Page): Locator {
  return fileList(page).getByRole("row", { selected: true });
}

/** Waits until this is the only selected row, also if several still are. */
export async function expectSelected(page: Page, name: string): Promise<void> {
  await expect(selectedRows(page).filter({ hasText: name })).toHaveCount(1);
  await expect(selectedRows(page)).toHaveCount(1);
}

/** Clicks on one of several choices as people do, who see its label but not the input. */
export async function pick(page: Page, name: string): Promise<void> {
  const choice = page.getByRole("radio", { name });
  await page.locator("label").filter({ has: choice }).click();
  await expect(choice).toBeChecked();
}

/** The panel above the doorstep. */
export function panel(page: Page): Locator {
  return page.getByRole("dialog");
}

/** What the mock backend would have done outside of the window, e.g. "show … in the file manager". */
export function watchOutside(page: Page): string[] {
  const notes: string[] = [];
  page.on("console", (message) => {
    const text = message.text();
    if (text.startsWith("[mock] ")) notes.push(text.slice("[mock] ".length));
  });
  return notes;
}

/** What a screen reader says by itself, e.g. the result of a job. */
export function status(page: Page, text: string): Locator {
  return page.getByRole("status").filter({ hasText: text });
}
