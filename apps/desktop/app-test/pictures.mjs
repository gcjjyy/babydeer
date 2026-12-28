/**
 * Takes the pictures for README.md with the real application, in twice the usual resolution.
 * Needs what run.sh needs, and ImageMagick.
 *
 *     SCRIPT=pictures.mjs SCREEN=2560x1600 \
 *       bash app-test/run.sh <babydeer-gui> <babydeer> ../../docs/images
 */
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  rmSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { until, Window } from "./webdriver.mjs";

const [gui, babydeer, target] = process.argv.slice(2).map((path) => resolve(path));
const work = mkdtempSync(join(tmpdir(), "babydeer-pictures-"));
process.env.GDK_SCALE = "2";
process.env.TZ = "Asia/Seoul";

const MB = 1024 * 1024;
/** A holiday on Jeju, in both languages. Files have a size in MB. */
const TRIP = {
  en: {
    downloads: "Downloads",
    name: "Jeju trip",
    days: ["Day 1 Seongsan", "Day 2 Hallasan", "Day 3 Udo"],
    photo: "Seongsan sunrise.jpg",
    files: [
      ["Boarding passes.pdf", 1.2],
      ["Budget.xlsx", 0.02],
      ["Diary.docx", 0.4],
      ["Hallasan trail.gpx", 0.3],
      ["Hotel booking.pdf", 0.4],
      ["Sea.mp4", 58],
      ["Waves.m4a", 6.1],
    ],
    hide: "Hide the file names, too",
  },
  ko: {
    downloads: "다운로드",
    name: "제주 여행",
    days: ["1일차 성산", "2일차 한라산", "3일차 우도"],
    photo: "성산 일출.jpg",
    files: [
      ["경비.xlsx", 0.02],
      ["바다.mp4", 58],
      ["숙소 예약.pdf", 0.4],
      ["여행 일기.docx", 0.4],
      ["탑승권.pdf", 1.2],
      ["파도 소리.m4a", 6.1],
      ["한라산 등산로.gpx", 0.3],
    ],
    hide: "파일 이름도 숨기기",
  },
};

const HOUR = 3_600_000;

function makeTrip({ downloads, name, days, photo, files }) {
  const folder = join(work, downloads, name);
  // The first morning, in Korea.
  const start = Date.UTC(2026, 4, 14, 0, 40);
  const date = (path, time) => utimesSync(path, time / 1000, time / 1000);
  const write = (path, size, time) => {
    writeFileSync(path, randomBytes(Math.round(size * MB)));
    date(path, time);
  };
  days.forEach((day, i) => {
    mkdirSync(join(folder, day), { recursive: true });
    const morning = start + i * 24 * HOUR;
    for (let n = 0; n < 9; n += 1) {
      const size = 2.1 + ((n * 37) % 23) / 10;
      write(join(folder, day, `IMG_${1042 + n * 7}.jpg`), size, morning + n * 1.1 * HOUR);
    }
    date(join(folder, day), morning + (9.3 + i) * HOUR);
  });
  // Written on the evenings of the journey.
  files.forEach(([file, size], i) => {
    write(join(folder, file), size, start + ((i % 3) * 24 + 9 + i * 0.37) * HOUR);
  });
  copyFileSync(join(import.meta.dirname, "photo.jpg"), join(folder, photo));
  date(join(folder, photo), start + 19.6 * HOUR);
  return folder;
}

let count = 0;
/** Starts the application with settings of its own, so that nothing is left from before. */
async function use(args, settings, action) {
  const folder = join(work, `settings-${(count += 1)}`);
  mkdirSync(folder);
  writeFileSync(join(folder, "config.json"), JSON.stringify(settings));
  const window = await Window.start(gui, args, { BABYDEER_CONFIG_DIR: folder });
  try {
    await action(window);
  } catch (error) {
    await window.picture(join(target, "failed.png")).catch(() => {});
    throw error;
  } finally {
    await window.close();
  }
}

async function save(window, name) {
  const file = join(work, "window.png");
  await window.picture(file);
  execFileSync("convert", [file, "-strip", "-quality", "90", join(target, `${name}.webp`)]);
  console.log(name);
}

const isShown = "return document.querySelector('.picture img')?.naturalWidth ?? 0";
mkdirSync(target, { recursive: true });

for (const [language, trip] of Object.entries(TRIP)) {
  const folder = makeTrip(trip);
  const archive = `${folder}.zip`;
  execFileSync(babydeer, ["create", archive, folder, "--contents", "--quiet"]);
  for (const theme of ["light", "dark"]) {
    const settings = { setupDone: true, language, theme };
    const suffix = language === "en" ? theme : `${language}-${theme}`;
    await use([archive], settings, async (window) => {
      await window.click("[role=row]", trip.photo);
      await until("the picture", async () => (await window.run(isShown)) > 0);
      await save(window, `archive-${suffix}`);
    });
    const items = readdirSync(folder).map((name) => join(folder, name));
    await use(["--shell-verb", "compress", ...items], settings, async (window) => {
      await window.click("label", "7z");
      await window.type("input[type=password]", null, "네 등불 under 1 bridge");
      await window.find("label:has(input:checked)", trip.hide);
      await save(window, `create-${suffix}`);
    });
  }
}
rmSync(work, { recursive: true });
