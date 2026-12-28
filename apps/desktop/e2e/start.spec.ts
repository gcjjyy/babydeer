import { expect, test } from "@playwright/test";
import { fileList, panel, row, watchOutside } from "./window";

test.beforeEach(async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(/^Drop an archive/);
});

test("opens an archive with the keyboard and goes back to the start", async ({ page }) => {
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveAccessibleName("Jeju trip.zip");
  await expect(page).toHaveTitle("Jeju trip.zip");
  await expect(fileList(page)).toBeFocused();

  await page.getByRole("button", { name: "Home" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(/^Drop an archive/);
  await expect(page).toHaveTitle("Baby Deer");
});

test("opens recent archives, but not those that are gone", async ({ page }) => {
  await expect(page.getByRole("button", { name: "old-website.tar.gz" })).toBeDisabled();
  await page.getByRole("button", { name: "paperboat-3.8.1.tar.gz" }).click();
  await expect(row(page, "Cargo.toml")).toBeVisible();
});

test("scrolls a full recent list without losing the main actions", async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 440 });
  await page.evaluate(async () => {
    const [archive] = await mock.recent();
    mock.recent = async () =>
      Array.from({ length: 20 }, (_, i) => ({
        ...archive!,
        name: `trip-${i}.zip`,
        path: `/trip-${i}.zip`,
      }));
    mock.sendIntent({ kind: "home" });
  });
  const last = page.getByRole("button", { name: "trip-19.zip" });
  await last.scrollIntoViewIfNeeded();
  await expect(last).toBeInViewport({ ratio: 1 });
  await expect(page.getByRole("button", { name: "Open archive" })).toBeInViewport({ ratio: 1 });
  await expect(page.getByRole("button", { name: "Compress files" })).toBeInViewport({ ratio: 1 });
});

test("says what will happen while files are over the window", async ({ page }) => {
  const sentence = page.getByRole("heading", { level: 1 });
  await page.evaluate(() => mock.drag("enter", [mock.pathOf("photos")]));
  await expect(sentence).toHaveText("Open Jeju trip.zip");
  await page.evaluate(() => mock.drag("over", []));
  await expect(sentence).toHaveText("Open Jeju trip.zip");
  await page.evaluate(() => mock.drag("leave", []));
  await expect(sentence).toHaveText(/^Drop an archive/);

  await page.evaluate(() => mock.drag("enter", mock.samples()));
  await expect(sentence).toHaveText("Compress 5 files");
  await page.evaluate(() => mock.drag("drop", mock.samples()));
  await expect(sentence).toHaveText("New archive");
});

test("asks what to do with several archives and extracts them", async ({ page }) => {
  await page.goto("/?speed=20");
  await expect(page.getByRole("button", { name: "Open archive" })).toBeVisible();
  await page.evaluate(() =>
    mock.drag(
      "drop",
      ["photos", "source"].map((id) => mock.pathOf(id)),
    ),
  );
  await expect(panel(page)).toHaveAccessibleName("What should happen with the 2 archives?");
  await expect(panel(page)).toContainText("paperboat-3.8.1.tar.gz");
  // The main button has the focus.
  await page.keyboard.press("Enter");
  await expect(page.getByRole("progressbar", { name: "Extracting" })).toBeVisible();
  await expect(page.getByRole("status")).toContainText(/^Extracted [\d,]+ files to Downloads/);
  await page.getByRole("button", { name: "Dismiss" }).click();
  await expect(page.getByRole("status")).toHaveCount(0);
});

test("skips a locked archive and says what became of it", async ({ page }) => {
  await page.goto("/?view=archives&speed=50");
  await page.getByRole("button", { name: "Extract all" }).click();
  await expect(panel(page)).toHaveAccessibleName("Contracts.zip is locked");
  await page.getByRole("button", { name: "Skip this archive" }).click();
  await expect(panel(page)).toHaveAccessibleName(/files extracted, 1 failed$/);
  await expect(panel(page)).toContainText("Contracts.zip");
});

test("opens each of several archives in a window", async ({ page }) => {
  await page.goto("/?view=archives");
  const outside = watchOutside(page);
  await page.getByRole("button", { name: "Open each in a window" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveAccessibleName("Jeju trip.zip");
  expect(outside).toEqual([
    'open a new window for {"kind":"open","path":"/home/mina/Documents/상반기 자료.egg"}',
    'open a new window for {"kind":"open","path":"/home/mina/Documents/Contracts.zip"}',
  ]);
});

test("asks what to do with archives and other files at once", async ({ page }) => {
  const drop = () =>
    page.evaluate(() => mock.drag("drop", [...mock.samples(), mock.pathOf("photos")]));
  await drop();
  await expect(panel(page)).toHaveAccessibleName("Open the archives, or compress everything?");
  await expect(page.getByRole("button", { name: "Compress 6 files" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(panel(page)).toHaveCount(0);

  await drop();
  // The main button has the focus.
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { level: 1 })).toHaveAccessibleName("Jeju trip.zip");
});
