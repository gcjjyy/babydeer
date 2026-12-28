/**
 * Looks at the states of the window in several languages and reports texts that are cut
 * off, stick out of their button, or need more lines there, unless the English ones do
 * the same. Run by hand after a build, in the container of README.md:
 *
 *     node e2e/layout.ts <folder> $(ls ../../locales)
 *
 * The folder gets a picture of everything that is reported.
 */
import { chromium, type Page } from "@playwright/test";
import { preview } from "vite";

/** All types of Node would be a dependency for this line only. */
declare const process: { argv: string[]; exitCode: number };

const [folder, ...chosen] = process.argv.slice(2);
if (!folder) throw new Error("usage: node e2e/layout.ts <folder> <language>...");
const languages = chosen.filter((language) => language !== "en");

const archive = (...states: string[]) => states.map((state) => `archive=photos&state=${state}`);
const settings = ["general", "files", "menu", "extract", "create", "passwords", "terminal"];
/** The addresses that are looked at. A number says how often Enter is pressed first. */
const STATES: (string | [address: string, enter: number])[] = [
  ...["empty", "drop-archive", "drop-archives", "drop-file", "drop-files", "drop-both"].map(
    (state) => `view=start&state=${state}`,
  ),
  "view=archives",
  "archive=photos",
  "archive=laptop",
  ...archive("selected", "one", "folder", "filter", "search", "nothing-found", "columns"),
  ...archive("tree", "pictures", "menu", "add", "destination", "new-folder", "context"),
  ...archive("rename", "encoding", "information", "comment", "trash", "change-password"),
  ...archive("delete", "changed", "drop", "working", "paused", "conflict", "done"),
  "archive=inner&state=program",
  "archive=old",
  "archive=locked",
  "archive=contracts&state=password",
  "archive=contracts&state=wrong-password",
  "archive=damaged&state=failed",
  "archive=empty",
  "archive=broken",
  "archive=photos&state=done&fail=job",
  "archive=photos&state=done&fail=read",
  "view=create",
  "view=convert",
  "view=hash",
  "view=hash&state=list",
  "view=hash&state=list&fail=verify",
  ...[...settings, "about"].map((page) => `view=settings&page=${page}`),
  ...[0, 1, 2, 3, 4, 5, 6, 7].map((enter): [string, number] => ["view=setup&speed=20", enter]),
  ["view=setup&speed=20&fail=system", 7],
  "view=task",
  "view=task&state=conflict",
  "view=task&task=test",
  "view=task&task=create",
];
const SIZES = [
  { width: 640, height: 440 },
  { width: 960, height: 640 },
];

interface Findings {
  /** What does not fit, by where it is in the page. */
  misfits: Record<string, string>;
  texts: string[];
}

function look(): Findings {
  const found: Findings["misfits"] = {};
  const all = new Set<string>();
  const place = (element: Element) => {
    const parts: string[] = [];
    for (let e: Element | null = element; e && e !== document.body; e = e.parentElement) {
      const same = [...(e.parentElement?.children ?? [])].filter(
        (s) => s.localName === e!.localName,
      );
      parts.unshift(`${e.localName}${same.indexOf(e)}`);
    }
    return parts.join(">");
  };
  const { scrollWidth } = document.documentElement;
  if (scrollWidth > innerWidth) found["window"] = `wider than the window: ${scrollWidth}`;
  const texts = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (texts.nextNode()) {
    const node = texts.currentNode as Text;
    const element = node.parentElement!;
    const text = node.data.trim();
    if (!text || !element.checkVisibility({ visibilityProperty: true })) continue;
    all.add(text);
    const range = document.createRange();
    range.selectNodeContents(node);
    const lines = new Set([...range.getClientRects()].map((line) => Math.round(line.top))).size;
    const own = range.getBoundingClientRect();
    if (own.width === 0) continue;
    const report = (what: string) => (found[place(element)] ??= `${what}: “${text}”`);
    for (let e: Element | null = element; e && e !== document.body; e = e.parentElement) {
      const box = e.getBoundingClientRect();
      // Only for screen readers.
      if (box.width <= 1 || box.height <= 1) break;
      const sticksOut = own.left < box.left - 1 || own.right > box.right + 1;
      const isCut = getComputedStyle(e).overflowX !== "visible";
      if (sticksOut && isCut) report("cut off");
      if (sticksOut && e.matches("button, a, label, th, dialog, [role]")) report("sticks out");
      if (isCut) break;
    }
    if (lines > 1 && element.closest("button, [role=tab], [role=menuitem]"))
      report(`${lines} lines`);
  }
  return { misfits: found, texts: [...all] };
}

async function open(page: Page, language: string, state: (typeof STATES)[number]) {
  const [address, enter] = typeof state === "string" ? [state, 0] : state;
  await page.goto(`/?${address}&lang=${language}`);
  await page.locator("#app > *").first().waitFor();
  await page.waitForTimeout(250);
  for (let i = 0; i < enter; i++) {
    await page.keyboard.press("Enter");
    await page.waitForTimeout(120);
  }
  return page.evaluate(look);
}

const server = await preview({ preview: { port: 4175, strictPort: true } });
const browser = await chromium.launch();
const newPage = (viewport: (typeof SIZES)[number]) =>
  browser.newPage({ baseURL: "http://localhost:4175", viewport, reducedMotion: "reduce" });

/** Tasks that several pages work on. */
const tasks = SIZES.flatMap((size) => STATES.map((state) => ({ size, state })));
const reports: string[] = [];
let next = 0;
async function work() {
  while (next < tasks.length) {
    const number = next++;
    const { size, state } = tasks[number]!;
    const page = await newPage(size);
    const english = await open(page, "en", state);
    for (const language of languages) {
      const { misfits } = await open(page, language, state);
      const own = Object.entries(misfits).filter(
        ([where, what]) =>
          english.misfits[where]?.split(":")[0] !== what.split(":")[0] &&
          // Names of files and the like are the same in all languages.
          !english.texts.some((text) => what.endsWith(`“${text}”`)),
      );
      if (own.length === 0) continue;
      const picture = `${language}-${size.width}-${number}.png`;
      await page.screenshot({ path: `${folder}/${picture}` });
      for (const [, what] of own)
        reports.push(`${language} ${size.width} ${state} ${what} (${picture})`);
    }
    await page.close();
  }
}
await Promise.all(Array.from({ length: 4 }, work));
for (const report of reports.sort()) console.log(report);
console.log(`${tasks.length} states in ${languages.length} languages, ${reports.length} reports`);
process.exitCode = reports.length > 0 ? 1 : 0;

await browser.close();
await server.close();
