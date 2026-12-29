import { expect, test } from "@playwright/test";
import { openArchive } from "./window";

declare global {
  var reportProgress: (percent: number | null) => void;
}

test.beforeEach(async ({ page }) => {
  await openArchive(page, "photos");
  // Hold the job still and choose exactly when each report arrives.
  await page.evaluate(() => {
    mock.pace.standstill = 0;
    const start = mock.start.bind(mock);
    mock.start = (request, emit) =>
      start(request, (event) => {
        if (event.event !== "progress") return emit(event);
        window.reportProgress = (percent) =>
          emit({
            ...event,
            doneBytes: percent ?? 0,
            totalBytes: percent === null ? null : 100,
            totalFiles: null,
          });
      });
  });
  await page.getByRole("button", { name: "Extract all" }).click();
  await page.waitForFunction(() => typeof window.reportProgress === "function");
});

for (const dir of ["ltr", "rtl"]) {
  test(`the bar and fawn move together without resizing during extraction (${dir})`, async ({
    page,
  }) => {
    const bar = page.getByRole("progressbar");
    const halfway = await bar.evaluate(async (track, direction) => {
      const strip = track.parentElement!;
      strip.dir = direction;
      const bounds = track.getBoundingClientRect();
      reportProgress(80);
      await Promise.resolve();
      // Inspect the middle of the transition without relying on a timer or frame rate.
      const transitions = strip
        .getAnimations({ subtree: true })
        .filter((a) => a instanceof CSSTransition);
      for (const animation of transitions) {
        animation.pause();
        animation.currentTime = Number(animation.effect!.getTiming().duration) / 2;
      }
      const fill = track.firstElementChild!.getBoundingClientRect();
      const fawn = strip.querySelector("svg")!.getBoundingClientRect();
      const rtl = direction === "rtl";
      return {
        properties: transitions.map((a) => a.transitionProperty),
        filled: (rtl ? bounds.right - fill.left : fill.right - bounds.left) / bounds.width,
        walked:
          (rtl ? bounds.right - fawn.right : fawn.left - bounds.left) / (bounds.width - fawn.width),
      };
    }, dir);
    expect(halfway.properties).toEqual(["transform", "transform"]);
    expect(halfway.filled).toBeCloseTo(0.4);
    expect(halfway.walked).toBeCloseTo(0.4);
    await expect(bar).toHaveAttribute("aria-valuenow", "80");
    await page.getByRole("button", { name: "Pause" }).click();
    await expect
      .poll(() => bar.evaluate((track) => track.getAnimations({ subtree: true }).length))
      .toBe(0);
  });
}

test("the unknown marker respects pause and reduced motion", async ({ page }) => {
  const bar = page.getByRole("progressbar");
  await page.evaluate(() => reportProgress(null));
  await expect(bar).not.toHaveAttribute("aria-valuenow");
  const animations = () =>
    bar.evaluate((track) => track.getAnimations({ subtree: true }).map((a) => a.playState));
  await expect.poll(animations).toEqual(["running"]);
  await page.getByRole("button", { name: "Pause" }).click();
  await expect.poll(animations).toEqual(["paused"]);
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.getByRole("button", { name: "Resume" }).click();
  await expect.poll(animations).toEqual([]);
  await page.evaluate(() => reportProgress(60));
  await expect(bar).toHaveAttribute("aria-valuenow", "60");
  // The next report changes the existing fill, which would normally animate.
  const moving = await bar.evaluate(async (track) => {
    reportProgress(80);
    await Promise.resolve();
    return track.parentElement!.getAnimations({ subtree: true }).length;
  });
  expect(moving).toBe(0);
  await expect(bar).toHaveAttribute("aria-valuenow", "80");
});
