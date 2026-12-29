import { expect, test } from "@playwright/test";
import { fileList, openArchive, panel, row, status, watchOutside } from "./window";

test("extracts, shows the progress and says where the files are", async ({ page }) => {
  const outside = watchOutside(page);
  await openArchive(page, "photos", "speed=4");
  await page.getByRole("button", { name: /^Extract to/ }).click();
  await page.getByRole("menuitemradio", { name: "Desktop" }).click();
  await page.keyboard.press("Control+e");

  const progress = page.getByRole("progressbar", { name: "Extracting" });
  await expect(progress).toBeVisible();
  await expect(progress).toHaveAttribute("aria-valuenow", /^[1-9]/);
  await expect(page).toHaveTitle(/^\d+% – Jeju trip\.zip$/);

  await expect(page.getByText("Extracted 133 files to Jeju trip")).toBeVisible();
  await expect(page).toHaveTitle("Jeju trip.zip");
  await page.getByRole("button", { name: "Show in folder" }).click();
  expect(outside).toEqual(["show /home/mina/Desktop/Jeju trip in the file manager"]);

  // The next action takes the place of the result.
  await row(page, "Budget.xlsx").click();
  await expect(page.getByRole("button", { name: "Extract 1 file" })).toBeVisible();
});

test("closes after successful extraction only when enabled", async ({ page }) => {
  const outside = watchOutside(page);
  await openArchive(page, "photos", "speed=30");
  await page.keyboard.press("Control+,");
  await page.getByRole("button", { name: "Extracting", exact: true }).click();
  await page
    .getByRole("checkbox", { name: "Close the window after successful extraction" })
    .check();
  await page.getByRole("button", { name: "Back", exact: true }).click();
  await page.getByRole("button", { name: "Extract all", exact: true }).click();
  await expect.poll(() => outside).toContain("close the window");
});

test("can be paused and cancelled", async ({ page }) => {
  await openArchive(page, "laptop", "speed=0.2");
  await page.getByRole("button", { name: "Extract all" }).click();
  const progress = page.getByRole("progressbar");
  await expect(progress).toHaveAttribute("aria-valuenow", /^[1-9]/);
  await page.getByRole("button", { name: "Pause" }).click();
  await expect(page.getByText("Paused")).toBeVisible();
  // The step that was under way when the button was pressed may still end.
  await page.waitForTimeout(200);
  const standing = await progress.getAttribute("aria-valuenow");
  await page.waitForTimeout(400);
  expect(await progress.getAttribute("aria-valuenow")).toBe(standing);

  await page.getByRole("button", { name: "Resume" }).click();
  await expect(progress).not.toHaveAttribute("aria-valuenow", standing!);
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(status(page, "Cancelled")).toBeVisible();
  await expect(progress).toHaveCount(0);
});

test("keeps the window until the job is done", async ({ page }) => {
  const outside = watchOutside(page);
  await openArchive(page, "laptop", "speed=0.2");
  await page.getByRole("button", { name: "Extract all" }).click();
  await expect(page.getByRole("button", { name: "Home" })).toBeDisabled();
  await page.evaluate(() => mock.sendIntent({ kind: "open", path: mock.pathOf("photos") }));
  await expect(page.getByRole("progressbar")).toBeVisible();
  expect(outside).toEqual([
    'open a new window for {"kind":"open","path":"/home/mina/Downloads/Jeju trip.zip"}',
  ]);
});

test("asks about every file that exists already", async ({ page }) => {
  await openArchive(page, "photos", "speed=1000");
  await page.getByRole("button", { name: /^New folder/ }).click();
  await page.getByRole("menuitemradio", { name: "Never" }).click();
  await page.getByRole("button", { name: "Extract all" }).click();

  await expect(panel(page)).toHaveAccessibleName("IMG_2166.jpg already exists here");
  await expect(panel(page)).toContainText("newer");
  await page.getByRole("button", { name: "Skip" }).click();
  await expect(panel(page)).toHaveAccessibleName("IMG_2167.jpg already exists here");
  await page.getByRole("button", { name: "Replace" }).click();
  await expect(panel(page)).not.toHaveAccessibleName("IMG_2167.jpg already exists here");
  await page.getByRole("checkbox", { name: "Do the same for all other files" }).check();
  await page.getByRole("button", { name: "Keep both" }).click();
  await expect(page.getByText("Extracted 132 files to Downloads")).toBeVisible();
  await expect(panel(page)).toHaveCount(0);
});

test("gives the keyboard back after the last question", async ({ page }) => {
  await openArchive(page, "photos", "speed=1000");
  await page.getByRole("button", { name: /^New folder/ }).click();
  await page.getByRole("menuitemradio", { name: "Never" }).click();
  await fileList(page).focus();
  await page.keyboard.press("Control+e");
  await expect(page.getByRole("button", { name: "Keep both" })).toBeFocused();
  while (await panel(page).isVisible()) {
    await page.keyboard.press("Enter");
    await page.waitForTimeout(150);
  }
  await expect(page.getByText("Extracted 133 files to Downloads")).toBeVisible();
  await expect(fileList(page)).toBeFocused();
});

test("asks for the password only once", async ({ page }) => {
  await openArchive(page, "contracts", "speed=1000");
  await page.getByRole("button", { name: "Extract all" }).click();
  await expect(page.getByRole("textbox", { name: "Password" })).toBeFocused();
  await page.keyboard.type("moon");
  await page.keyboard.press("Enter");
  await expect(page.getByText("Extracted 4 files to Contracts")).toBeVisible();

  await row(page, "Signature.png").click();
  await expect(page.getByRole("complementary").locator("img")).toBeVisible();
  await page.keyboard.press("Control+e");
  await expect(page.getByText("Extracted 1 file to Documents")).toBeVisible();
});

test("lists the files that failed and offers a repair", async ({ page }) => {
  await openArchive(page, "damaged", "speed=1000");
  await page.keyboard.press("Control+e");
  await expect(panel(page)).toHaveAccessibleName("21 files extracted, 3 are damaged");
  await expect(panel(page).getByRole("listitem")).toHaveCount(3);
  await expect(panel(page).getByRole("listitem").last()).toContainText(
    "The end of the archive is missing.",
  );
  await panel(page).getByRole("button", { name: "Repair archive" }).click();
  await expect(panel(page)).toHaveAccessibleName("21 files rescued, 3 are lost");
  await expect(panel(page)).toContainText("Saved as Backup 2019.repair.zip");
});

test("offers another folder if the disk is full", async ({ page }) => {
  // It begins by itself, so the list has the focus for a moment at most.
  await page.goto("/?archive=photos&state=failed");
  await expect(panel(page)).toHaveAccessibleName("The disk is full");
  await expect(panel(page)).toContainText("Free some space");
  const destinations = () =>
    page.evaluate(() =>
      mock.requests.map((request) => request.kind === "extract" && request.destination),
    );
  const [full] = await destinations();
  await panel(page).getByRole("button", { name: "Choose another folder" }).click();
  await expect.poll(async () => (await destinations()).length).toBe(2);
  expect((await destinations())[1]).not.toEqual(full);
});

test("asks before the window is closed during a job", async ({ page }) => {
  const outside = watchOutside(page);
  await openArchive(page, "laptop", "speed=0.2");
  await page.getByRole("button", { name: "Extract all" }).click();
  await expect(page.getByRole("progressbar")).toHaveAttribute("aria-valuenow", /^[1-9]/);
  await page.evaluate(() => mock.pressClose());
  await expect(panel(page)).toHaveAccessibleName("Stop the work and close the window?");
  await page.keyboard.press("Escape");
  await expect(panel(page)).toHaveCount(0);
  await expect(page.getByRole("progressbar")).toBeVisible();
  expect(outside).toEqual([]);

  await page.evaluate(() => mock.pressClose());
  await page.getByRole("button", { name: "Stop and close" }).click();
  await expect.poll(() => outside).toEqual(["close the window"]);
});

test("closing during compression asks first and stops the writer", async ({ page }) => {
  const outside = watchOutside(page);
  await page.goto("/?view=create&speed=30");
  await page.getByText("7z", { exact: true }).click();
  await page.getByRole("button", { name: "Smallest", exact: true }).click();
  await page.evaluate(() => (mock.pace.standstill = 0.1));
  await page.getByRole("button", { name: "Compress", exact: true }).click();
  await expect(page.getByRole("progressbar")).toHaveAttribute("aria-valuenow", /^[1-9]/);
  await page.evaluate(() => mock.pressClose());
  await expect(panel(page)).toHaveAccessibleName("Stop the work and close the window?");
  await page.getByRole("button", { name: "Stop and close" }).click();
  await expect.poll(() => outside).toEqual(["close the window"]);
});

test("asks before Ctrl+W stops a job, and forgets the question when the job ends", async ({
  page,
}) => {
  const outside = watchOutside(page);
  await openArchive(page, "photos", "speed=1000");
  await page.getByRole("button", { name: "Extract all" }).click();
  await page.keyboard.press("Control+w");
  await expect(panel(page)).toHaveAccessibleName(/Stop the work/);
  await expect(page.getByText(/^Extracted/)).toBeVisible();
  await expect(panel(page)).toBeHidden();
  await page.keyboard.press("Control+e");
  await expect(page.getByRole("button", { name: "Pause" })).toBeVisible();
  await expect(panel(page)).toBeHidden();
  expect(outside).toEqual([]);
});

test("does not lose what was changed in another program", async ({ page }) => {
  const outside = watchOutside(page);
  await openArchive(page, "photos", "speed=1000");
  await page.evaluate(() => mock.changeEntry(1, "Itinerary.docx"));
  await page.evaluate(() => mock.pressClose());
  await expect(panel(page)).toHaveAccessibleName("Itinerary.docx was changed in another program.");
  await page.keyboard.press("Escape");
  await expect(panel(page)).toBeHidden();
  expect(outside).toEqual([]);
  await page.evaluate(() => mock.pressClose());
  await panel(page).getByRole("button", { name: "Save in the archive" }).click();
  await expect.poll(() => outside).toEqual(["close the window"]);
});

test("closes the window at once if nothing is going on", async ({ page }) => {
  const outside = watchOutside(page);
  await openArchive(page, "photos");
  await page.evaluate(() => mock.pressClose());
  await expect.poll(() => outside).toEqual(["close the window"]);
});

test("extracts ordinary programs and scripts without asking to review them", async ({ page }) => {
  const outside = watchOutside(page);
  await openArchive(page, "inner", "speed=1000&platform=windows");
  await row(page, "audio").click();
  await row(page, "wifi").click({ modifiers: ["Control"] });
  await page.keyboard.press("Control+e");
  await expect(page.getByText(/^Extracted 4 files/)).toBeVisible();

  await row(page, "audio").dblclick();
  await row(page, "setup.exe").dblclick();
  await expect(panel(page).getByRole("button", { name: "Run anyway" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(panel(page)).toHaveCount(0);
  expect(outside).toEqual([]);
});

test("reviews only the disguised invoice, cancels by default and can omit it", async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 440 });
  await openArchive(page, "inner", "speed=1000&platform=windows");
  await page.keyboard.press("Control+e");
  await expect(panel(page)).toHaveAccessibleName("Check the files in drivers.zip");
  await expect(panel(page).getByRole("listitem")).toHaveCount(1);
  await expect(panel(page)).toContainText("Invoice_2021.pdf.exe");
  await expect(panel(page).getByRole("button", { name: "Cancel" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(status(page, "Cancelled")).toBeVisible();

  await page.keyboard.press("Control+e");
  await panel(page).getByText("Limit execution").click();
  await expect(panel(page)).toContainText("Other apps can still run scripts.");
  await panel(page).getByText("Skip flagged files").click();
  await panel(page).getByRole("button", { name: "Continue" }).click();
  await expect(page.getByText(/^Extracted 6 files/)).toBeVisible();
});
