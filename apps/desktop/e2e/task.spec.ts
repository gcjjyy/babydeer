import { expect, test, type Page } from "@playwright/test";
import { panel, watchOutside } from "./window";

test.use({ viewport: { width: 480, height: 220 } });

/** What the interface asked the window to be, in pixels. */
const height = (page: Page) => page.evaluate(() => parseFloat(document.body.style.height));

test("closes itself after success", async ({ page }) => {
  const outside = watchOutside(page);
  await page.goto("/?view=task&archive=photos&speed=20");
  await expect(page.getByRole("heading")).toHaveAccessibleName("Jeju trip.zip");
  await expect(page.getByRole("progressbar", { name: "Extracting" })).toBeVisible();
  await expect(page.getByRole("status")).toContainText(/^Extracted/);
  await expect.poll(() => outside).toEqual(["close the window"]);
});

test("stays as long as somebody is looking", async ({ page }) => {
  const outside = watchOutside(page);
  await page.goto("/?view=task&task=create&speed=50");
  await expect(page.getByRole("progressbar", { name: "Compressing" })).toBeVisible();
  await page.mouse.move(200, 20);
  await expect(page.getByRole("status")).toContainText(/^Compressed/);
  await page.waitForTimeout(2200);
  await page.getByRole("button", { name: "Show in folder" }).click();
  expect(outside).toEqual([expect.stringMatching(/^show .*Documents\.zip/)]);
  await page.evaluate(() => document.dispatchEvent(new PointerEvent("pointerleave")));
  await expect.poll(() => outside.at(-1)).toBe("close the window");
});

test("grows for a question", async ({ page }) => {
  await page.goto("/?view=task&archive=photos&state=conflict&speed=20");
  await expect(panel(page)).toHaveAccessibleName(/already exists here$/);
  await expect.poll(() => height(page)).toBeGreaterThan(260);
  // Title, strip and numbers stay visible above it.
  await expect.poll(async () => (await panel(page).boundingBox())!.y).toBeCloseTo(156, 0);
  await page.getByLabel("Do the same for all other files").check();
  await page.getByRole("button", { name: "Keep both" }).click();
  await expect.poll(() => height(page)).toBe(220);
});

test("stays with an explanation after a failure", async ({ page }) => {
  const outside = watchOutside(page);
  await page.goto("/?view=task&archive=photos&fail=job&speed=50");
  await expect(panel(page)).toHaveAccessibleName(/disk is full/);
  await page.waitForTimeout(2000);
  expect(outside).toEqual([]);
  await panel(page).getByRole("button", { name: "Close" }).click();
  await expect.poll(() => outside).toEqual(["close the window"]);
});

test("names the archive it is at if there are several", async ({ page }) => {
  await page.goto("/?view=task&task=test&speed=0.5");
  await expect(page.getByRole("heading")).toHaveAccessibleName("Jeju trip.zip (1 of 2)");
  await page.getByRole("button", { name: "Cancel" }).click();
});

test("keeps file counts, size, speed and time readable in a narrow extraction window", async ({
  page,
}) => {
  // Use long values in a real job without allocating millions of mock entries.
  await page.addInitScript(() => {
    Object.defineProperty(window, "mock", {
      configurable: true,
      set(backend: typeof mock) {
        Object.defineProperty(window, "mock", { value: backend, configurable: true });
        const start = backend.start.bind(backend);
        backend.start = (request, emit) =>
          start(request, (event) => {
            if (event.event !== "progress") return emit(event);
            emit({
              ...event,
              doneFiles: 1729800,
              totalFiles: 2594000,
              doneBytes: 21010425230,
              totalBytes: 39155302341,
              speed: 85874352,
              remaining: 11271,
            });
          });
      },
    });
  });
  for (const lang of ["de", "ko"]) {
    await page.goto(`/?view=task&archive=photos&lang=${lang}&speed=0.1`);
    const bar = page.getByRole("progressbar");
    await expect(bar).toHaveAttribute("aria-valuenow", /^53/);
    await page.evaluate(() => document.fonts.ready);
    const metrics = page.locator("main .progress");
    await expect(metrics).toContainText(lang === "ko" ? "2,594,000" : "2.594.000");
    await expect(metrics).toContainText(lang === "ko" ? "남은 시간" : "Restzeit");
    await expect(metrics.locator("span")).toHaveCount(4);
    // A smaller logical viewport simulates larger text in the same physical window.
    await page.setViewportSize({ width: 300, height: 220 });
    await expect.poll(() => height(page)).toBeGreaterThan(220);
    await expect
      .poll(() =>
        metrics.evaluate((root) => {
          const footer = document.querySelector("footer")!.getBoundingClientRect();
          return Array.from(root.querySelectorAll("span, strong"))
            .filter(
              (node) =>
                node.scrollWidth > node.clientWidth + 1 ||
                node.scrollHeight > node.clientHeight + 1 ||
                node.getBoundingClientRect().bottom > footer.top,
            )
            .map((node) => node.textContent);
        }),
      )
      .toEqual([]);
    await page.setViewportSize({ width: 480, height: 220 });
    await expect.poll(() => height(page)).toBe(220);
  }
});
