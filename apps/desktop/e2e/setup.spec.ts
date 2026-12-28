import { expect, test, type Page } from "@playwright/test";
import { watchOutside } from "./window";

const question = (page: Page) => page.getByRole("heading", { level: 1 });
const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });
const settings = (page: Page) => page.evaluate(() => mock.startup().then((s) => s.settings));

test("asks six questions, one click each, and changes nothing before the end", async ({ page }) => {
  await page.goto("/?view=setup&speed=20");
  await expect(question(page)).toHaveText("Which language do you want to use?");
  await expect(page.getByText("Question 1 of 6")).toBeVisible();
  await page.getByText("English", { exact: true }).click();
  await expect(question(page)).toHaveText("Which files should open with Baby Deer?");
  await page.getByText("All archives").click();
  await expect(question(page)).toHaveText("What should a double click do?");
  await page.getByText("Extract right away").click();
  await expect(question(page)).toHaveText("Do you want Baby Deer in the right-click menu?");
  await page.getByText("Yes", { exact: true }).click();
  await expect(question(page)).toHaveText("How do you usually want to compress?");
  await page.getByText("Smallest files").click();
  await expect(question(page)).toHaveText("Do you also use a terminal or an AI assistant?");
  await page.getByText("Yes, set up the command").click();

  await expect(question(page)).toHaveText("Is everything right?");
  await expect(page.locator("dl")).toContainText("All archives");
  expect(await settings(page)).toMatchObject({ create: { format: "zip" } });

  await button(page, "Set up Baby Deer").click();
  await expect(question(page)).toHaveText("Baby Deer is ready");
  await expect(page.getByRole("listitem")).toHaveText([
    "Your answers are saved",
    /^\d+ file types open with Baby Deer$/,
    "Baby Deer is in the right-click menu",
    "The command babydeer works in every new terminal",
  ]);
  expect(await settings(page)).toMatchObject({
    setupDone: true,
    language: null,
    extract: { doubleClick: "extract" },
    create: { format: "7z" },
  });
  await button(page, "Start").click();
  await expect(button(page, "Open archive")).toBeVisible();
});

test("works with the keyboard and goes back", async ({ page }) => {
  await page.goto("/?view=setup&speed=20");
  await expect(page.getByRole("radio", { name: /^English/ })).toBeFocused();
  await expect(button(page, "Back")).toHaveCount(0);
  await page.keyboard.press("Enter");
  await expect(page.getByRole("radio", { name: /^The common ones/ })).toBeFocused();
  await page.keyboard.press("ArrowDown");
  // Choosing with the arrows is not deciding yet.
  await expect(question(page)).toHaveText("Which files should open with Baby Deer?");
  await page.keyboard.press("Enter");
  await expect(question(page)).toHaveText("What should a double click do?");
  await button(page, "Back").click();
  await expect(page.getByRole("radio", { name: /^All archives/ })).toBeChecked();
});

test("changes a single answer from the summary", async ({ page }) => {
  await page.goto("/?view=setup&speed=20");
  await expect(page.getByRole("radio", { name: /^English/ })).toBeFocused();
  for (let i = 0; i < 6; i++) {
    await expect(page.getByText(`Question ${i + 1} of 6`)).toBeVisible();
    await page.keyboard.press("Enter");
  }
  await expect(question(page)).toHaveText("Is everything right?");
  await button(page, "Change").nth(1).click();
  await page.getByText("Let me choose").click();
  await page.getByRole("checkbox", { name: "Rare" }).check();
  await page.getByLabel("ACE").uncheck();
  await button(page, "Next").click();
  await expect(question(page)).toHaveText("Is everything right?");
  await expect(page.locator("dl")).toContainText(/\d+ file types/);
});

test("shows the selected language and a way back when revising the first answer", async ({
  page,
}) => {
  await page.setViewportSize({ width: 640, height: 440 });
  await page.goto("/?view=setup&speed=20");
  await page.getByText("한국어").click();
  for (let i = 2; i <= 6; i++) {
    await expect(page.getByText(`질문 6개 중 ${i}번째`)).toBeVisible();
    await page.keyboard.press("Enter");
  }
  await button(page, "바꾸기").first().click();
  await expect(page.getByRole("radio", { name: "한국어" })).toBeFocused();
  await expect(page.getByText("한국어")).toBeInViewport({ ratio: 1 });
  await button(page, "뒤로").click();
  await expect(question(page)).toHaveText("이대로 할까요?");
});

test("asks nothing about a menu that is not possible", async ({ page }) => {
  await page.goto("/?view=setup&speed=20&fail=menu");
  await expect(page.getByRole("radio", { name: /^English/ })).toBeFocused();
  for (let i = 0; i < 5; i++) {
    await expect(page.getByText(`Question ${i + 1} of 5`)).toBeVisible();
    await page.keyboard.press("Enter");
  }
  await expect(page.locator("dt")).toHaveCount(5);
  await expect(page.locator("dl")).not.toContainText("menu");
  await button(page, "Set up Baby Deer").click();
  await expect(question(page)).toHaveText("Baby Deer is ready");
});

test("switches the language at once, but only until setup is skipped", async ({ page }) => {
  await page.goto("/?view=setup&speed=20");
  await page.getByText("한국어").click();
  await expect(question(page)).toHaveText("어떤 파일을 아기사슴으로 열까요?");
  await button(page, "설정 건너뛰기").click();
  await expect(button(page, "Open archive")).toBeVisible();
  expect(await settings(page)).toMatchObject({ setupDone: true, language: null });
});

test("sends the user to the system if it insists on asking", async ({ page }) => {
  await page.goto("/?view=setup&platform=windows&speed=20&fail=system");
  const outside = watchOutside(page);
  await expect(page.getByRole("radio", { name: /^English/ })).toBeFocused();
  for (let i = 0; i < 6; i++) {
    await expect(page.getByText(`Question ${i + 1} of 6`)).toBeVisible();
    await page.keyboard.press("Enter");
  }
  await button(page, "Set up Baby Deer").click();
  await expect(question(page)).toHaveText("Baby Deer is almost ready");
  await expect(page.getByText("Your confirmation is needed for ZIP")).toBeVisible();
  await button(page, "Open system settings").click();
  expect(outside).toEqual(["open the settings of the system"]);
  // There, the user does what the text says.
  await page.evaluate(() => mock.confirmInSystem());
  await expect(question(page)).toHaveText("Baby Deer is ready");
});

test("points to Finder for menu actions and file associations on macOS", async ({ page }) => {
  await page.goto("/?view=setup&platform=macos&speed=20&fail=system");
  const menu = page.getByText(/Finder.*Quick Actions.*Services/);
  await expect(page.getByRole("radio", { name: /^English/ })).toBeFocused();
  for (let i = 1; i <= 6; i++) {
    await expect(page.getByText(`Question ${i} of 6`)).toBeVisible();
    if (i === 4) await expect(menu).toBeVisible();
    await page.keyboard.press("Enter");
  }
  await button(page, "Set up Baby Deer").click();
  await expect(menu).toBeVisible();
  await expect(page.getByText(/Get Info.*Open with.*Change All/)).toBeVisible();
  await expect(button(page, "Open system settings")).toHaveCount(0);
});
