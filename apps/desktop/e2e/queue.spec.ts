import { expect, test, type Page } from "@playwright/test";
import { panel, watchOutside } from "./window";

function button(page: Page, name: string | RegExp) {
  return page.getByRole("button", { name, exact: typeof name === "string" });
}

function history(page: Page) {
  return page.getByRole("list", { name: "History in this window" }).getByRole("listitem");
}

async function drop(page: Page, ...archives: string[]) {
  await page.evaluate((ids) => {
    mock.drag(
      "enter",
      ids.map((id) => mock.pathOf(id)),
    );
    mock.drag("drop", []);
  }, archives);
}

async function openQueue(page: Page) {
  await page.goto("/?speed=30");
  await button(page, "Job queue").click();
}

async function select(page: Page, label: RegExp, value: string) {
  await button(page, label).click();
  await page.getByRole("option", { name: value, exact: true }).click();
}

test("reorders separate extractions and clears the window's history", async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 440 });
  await page.goto("/?speed=30");
  await expect(button(page, "Job queue")).toBeVisible();
  await drop(page, "photos", "source");
  await button(page, "Add to queue").click();
  await button(page, "Move ‘Jeju trip.zip’ down").click();
  await button(page, "Start queue").click();
  await expect(history(page)).toHaveCount(2);
  await expect(history(page).first()).toContainText("Jeju trip.zip");
  await expect(page.getByRole("progressbar", { name: "Job queue" })).toHaveAttribute(
    "aria-valuenow",
    "100",
  );
  await expect(page.getByText("Done 2", { exact: true })).toBeVisible();
  await button(page, "Back").click();
  await expect(panel(page)).toHaveCount(0);
  await button(page, "Job queue").click();
  await button(page, "Clear history").click();
  await expect(history(page)).toHaveCount(0);
});

test("stopping a paused job leaves later jobs waiting for an explicit start", async ({ page }) => {
  await openQueue(page);
  await page.evaluate(() => (mock.pace.standstill = 0.1));
  await drop(page, "photos", "source");
  await button(page, "Start queue").click();
  await button(page, "Pause").click();
  await expect(button(page, "Resume")).toBeVisible();
  await expect(button(page, "Back")).toBeDisabled();
  await button(page, "Stop").click();
  await expect(history(page)).toHaveCount(1);
  await expect(history(page)).toContainText("Cancelled");
  await page.evaluate(() => (mock.pace.standstill = null));
  await button(page, "Start queue").click();
  await expect(history(page)).toHaveCount(2);
  await expect(history(page).first()).toContainText("Done");
});

test("only the active item is described as running in Korean", async ({ page }) => {
  await page.goto("/?lang=ko&speed=30");
  await button(page, "작업 대기열").click();
  await page.evaluate(() => (mock.pace.standstill = 0.1));
  await drop(page, "photos", "source");
  await button(page, "작업 시작").click();
  await expect(page.getByText("압축 푸는 중", { exact: true }).first()).toBeVisible();
  const waiting = page.getByRole("list", { name: "작업 대기열" });
  await expect(waiting).toContainText("모두 풀기");
  await expect(waiting).not.toContainText("압축 푸는 중");
  await button(page, "그만두기").click();
  await expect(page.getByRole("list", { name: "이 창의 작업 기록" })).toContainText("모두 풀기");
  await expect(page.getByText("압축 푸는 중", { exact: true })).toHaveCount(0);
});

test("confirming close during a batch never starts the next job", async ({ page }) => {
  const outside = watchOutside(page);
  await openQueue(page);
  await page.evaluate(() => (mock.pace.standstill = 0.1));
  await drop(page, "photos", "source");
  await button(page, "Start queue").click();
  await expect(page.getByRole("progressbar")).toHaveAttribute("aria-valuenow", /^[1-9]/);
  await page.evaluate(() => mock.pressClose());
  await expect(panel(page)).toHaveAccessibleName("Stop the work and close the window?");
  await button(page, "Stop and close").click();
  await expect.poll(() => outside).toEqual(["close the window"]);
  expect(await page.evaluate(() => mock.requests.length)).toBe(1);
});

test("reports failures, skips the sleep timer and retries only failed jobs", async ({ page }) => {
  await openQueue(page);
  await select(page, /^Action/, "Test");
  await drop(page, "damaged", "photos");
  await select(page, /^After success/, "Sleep");
  await button(page, "Start queue").click();
  await expect(history(page)).toHaveCount(2);
  await expect(button(page, /^After success/)).toHaveAccessibleName(/Do nothing/);
  await button(page, "Retry failed jobs (1)").click();
  await expect(history(page)).toHaveCount(3);
  const requests = await page.evaluate(() =>
    mock.requests.map((job) => (job.kind === "test" ? job.archives : null)),
  );
  expect(requests).toEqual([
    ["/home/mina/Downloads/Backup 2019.zip"],
    ["/home/mina/Downloads/Jeju trip.zip"],
    ["/home/mina/Downloads/Backup 2019.zip"],
  ]);
});

test("allows cancelling sleep after success and forgets that choice", async ({ page }) => {
  const notes = watchOutside(page);
  await page.clock.install();
  await openQueue(page);
  await button(page, "Add archives").click();
  await select(page, /^After success/, "Sleep");
  await button(page, "Start queue").click();
  await expect(panel(page)).toHaveAccessibleName("Sleep");
  await expect(panel(page)).toContainText("Time left");
  await button(page, "Cancel").click();
  await page.clock.fastForward(31_000);
  await expect(button(page, /^After success/)).toHaveAccessibleName(/Do nothing/);
  expect(notes).not.toContain("power sleep");
});

test("a shell extraction uses the chosen folder once, even after visiting history", async ({
  page,
}) => {
  await page.goto("/?speed=30");
  await expect(button(page, "Job queue")).toBeVisible();
  await page.evaluate(() =>
    mock.sendIntent({ kind: "extract-to", archives: [mock.pathOf("photos")] }),
  );
  await expect(page.getByRole("status")).toContainText(/Extracted .* to Jeju trip/);
  await button(page, "Job queue").click();
  await expect(history(page)).toHaveCount(1);
  await button(page, "Back").click();
  await page.evaluate(() => {
    mock.chooseFolder = async () => null;
    mock.sendIntent({ kind: "extract-to", archives: [mock.pathOf("source")] });
  });
  await expect(button(page, "Job queue")).toBeVisible();
  const requests = await page.evaluate(() => mock.requests);
  expect(requests).toHaveLength(1);
  expect(requests[0]).toMatchObject({
    kind: "extract",
    destination: "/home/mina/Documents/Travel",
  });
});

test("keeps the chosen action on each job and asks about secrets only while running", async ({
  page,
}) => {
  await openQueue(page);
  // File dialogs return asynchronously. Resolve the folder after the next two drops.
  await page.evaluate(() => {
    mock.chooseFolder = () =>
      new Promise((resolve) => {
        window.addEventListener("finish-picker", () => resolve("/home/mina/Documents/Travel"), {
          once: true,
        });
      });
  });
  await select(page, /^Action/, "Compress");
  await button(page, "Add folder").click();
  await select(page, /^Action/, "Convert");
  await drop(page, "source");
  await select(page, /^Action/, "Test");
  await drop(page, "contracts");
  await expect(button(page, "Start queue")).toBeDisabled();
  await page.evaluate(() => window.dispatchEvent(new Event("finish-picker")));
  const waiting = page.getByRole("list", { name: "Job queue" }).getByRole("listitem");
  await expect(waiting).toHaveCount(3);
  await expect(waiting.first()).toContainText("Travel");
  await expect(waiting.first()).toContainText(/Compress\s*· ZIP/);
  await button(page, "Start queue").click();
  await expect(panel(page)).toHaveAccessibleName("Contracts.zip is locked");
  await panel(page).locator('input[type="password"]').fill("moon");
  await page.keyboard.press("Enter");
  await expect(history(page)).toHaveCount(3);
  await expect(page.getByText("Done 3", { exact: true })).toBeVisible();
  const requests = await page.evaluate(() => mock.requests);
  expect(requests.map((request) => request.kind)).toEqual(["create", "convert", "test"]);
  expect(JSON.stringify(requests)).not.toContain("moon");
});

test("requests sleep from the mock once, only after the full countdown", async ({ page }) => {
  const notes = watchOutside(page);
  await page.clock.install();
  await openQueue(page);
  await drop(page, "photos");
  await select(page, /^After success/, "Sleep");
  await button(page, "Start queue").click();
  await expect(panel(page)).toHaveAccessibleName("Sleep");
  await page.clock.runFor(25_000);
  expect(notes).not.toContain("power sleep");
  await page.clock.runFor(6_000);
  await expect(button(page, /^After success/)).toHaveAccessibleName(/Do nothing/);
  expect(notes.filter((note) => note === "power sleep")).toHaveLength(1);
});

test("searches extracted files across jobs and reveals the actual output path", async ({
  page,
}) => {
  await page.setViewportSize({ width: 640, height: 440 });
  const outside = watchOutside(page);
  await openQueue(page);
  await drop(page, "photos", "source");
  await button(page, "Start queue").click();
  await expect(history(page)).toHaveCount(2);
  const search = page.getByRole("searchbox", { name: "Search jobs and extracted files" });
  await search.fill("img_2031");
  await expect(history(page)).toHaveCount(1);
  await expect(history(page)).toContainText("IMG_2031.jpg");
  await history(page).getByRole("button", { name: "Show in folder" }).last().click();
  await expect
    .poll(() => outside)
    .toContainEqual(expect.stringMatching(/Day 1 Seongsan\/IMG_2031.jpg in the file manager$/));
  await search.fill("not present");
  await expect(page.getByText("Nothing found")).toBeVisible();
  await search.press("Escape");
  await expect(history(page)).toHaveCount(2);
  await button(page, "Clear history").click();
  await expect(search).toHaveCount(0);
});
