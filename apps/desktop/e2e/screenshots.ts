/**
 * Pictures of the app for the website and the README, in all languages and themes that
 * are shown there. Run by hand after a build, in the container of README.md:
 *
 *     node e2e/screenshots.ts <folder>
 */
import { chromium, type Page } from "@playwright/test";
import { preview } from "vite";

/** All types of Node would be a dependency for this line only. */
declare const process: { argv: string[] };

const folder = process.argv[2];
if (!folder) throw new Error("usage: node e2e/screenshots.ts <folder>");

const LANGUAGES = { en: "en-US", ko: "ko-KR" };
const THEMES = ["light", "dark"] as const;

/** Address of each picture, and what is done before it is taken. */
const PICTURES: Record<string, [address: string, prepare?: (page: Page) => Promise<void>]> = {
  start: ["view=start"],
  archive: ["archive=photos&state=one"],
  pictures: ["archive=photos&state=pictures"],
  create: ["view=create"],
  setup: [
    "view=setup",
    async (page) => {
      // Four answers build half of the house and lead to the menu.
      for (let i = 0; i < 3; i++) {
        await page.keyboard.press("Enter");
        await page.waitForTimeout(300);
      }
    },
  ],
  progress: ["archive=photos&state=working"],
  task: [
    "view=task&archive=photos",
    async (page) => {
      await page.evaluate(() => (mock.pace.standstill = 0.42));
      await page.waitForFunction(
        () =>
          Number(document.querySelector('[role="progressbar"]')?.getAttribute("aria-valuenow")) >=
          41,
      );
    },
  ],
};

const server = await preview({ preview: { port: 4174, strictPort: true } });
const browser = await chromium.launch();

for (const [language, locale] of Object.entries(LANGUAGES)) {
  for (const theme of THEMES) {
    const context = await browser.newContext({
      baseURL: "http://localhost:4174",
      viewport: { width: 1280, height: 800 },
      deviceScaleFactor: 2,
      colorScheme: theme,
      // Nothing is caught while it moves.
      reducedMotion: "reduce",
      locale,
      timezoneId: "Asia/Seoul",
    });
    for (const [name, [address, prepare]] of Object.entries(PICTURES)) {
      const page = await context.newPage();
      if (name === "task") await page.setViewportSize({ width: 480, height: 196 });
      await page.goto(`/?${address}&lang=${language}&theme=${theme}`);
      await page.getByRole("main").or(page.locator("#app > *")).first().waitFor();
      await page.waitForTimeout(800);
      await prepare?.(page);
      await page.waitForLoadState("networkidle");
      await page.waitForTimeout(400);
      await page.screenshot({ path: `${folder}/${name}-${language}-${theme}.png` });
      await page.close();
    }
    await context.close();
  }
}

await browser.close();
await server.close();
