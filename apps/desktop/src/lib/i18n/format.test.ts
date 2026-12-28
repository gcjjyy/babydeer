import { beforeEach, describe, expect, test } from "vitest";
import {
  formatDate,
  formatDay,
  formatDuration,
  formatPercent,
  formatRemaining,
  formatSize,
  formatSizeInColumn,
  formatSpeed,
} from "./format";
import { setLanguage } from "./index.svelte";
import { languages } from "./messages";

const KB = 1024;
const MB = 1024 * KB;
const GB = 1024 * MB;

beforeEach(() => setLanguage("en"));

describe("sizes", () => {
  test.each([
    [0, "0 B"],
    [1023, "1,023 B"],
    [KB, "1 KB"],
    [1.5 * MB, "1.5 MB"],
    [1.244 * GB, "1.24 GB"],
    [38.26 * MB, "38.3 MB"],
    [981.4 * MB, "981 MB"],
  ])("%d bytes", (bytes, text) => expect(formatSize(bytes)).toBe(text));

  test("four digits move on to the next unit", () => {
    expect(formatSize(999 * KB)).toBe("999 KB");
    expect(formatSize(1010 * KB)).toBe("0.986 MB");
    expect(formatSize(999.6 * MB)).toBe("0.976 GB");
  });

  test("columns always have three digits, except for bytes", () => {
    expect(formatSizeInColumn(5.5 * MB)).toBe("5.50 MB");
    expect(formatSizeInColumn(48 * KB)).toBe("48.0 KB");
    expect(formatSizeInColumn(612)).toBe("612 B");
  });

  test("unknown sizes are left out", () => {
    expect(formatSize(null)).toBe("");
    expect(formatSizeInColumn(null)).toBe("");
  });

  test("Korean has no space before the unit", async () => {
    await setLanguage("ko");
    expect(formatSize(1.5 * MB)).toBe("1.5MB");
    expect(formatSpeed(310 * MB)).toBe("초당 310MB");
  });
});

test("percentages do not claim that nothing or everything is done", () => {
  expect(formatPercent(0)).toBe("0%");
  expect(formatPercent(0.0004)).toBe("0.04%");
  expect(formatPercent(0.624)).toBe("62%");
  expect(formatPercent(0.9961)).toBe("99.6%");
  expect(formatPercent(0.99999)).toBe("99.9%");
  expect(formatPercent(1)).toBe("100%");
});

describe("durations", () => {
  test.each([
    [0.2, "1 second"],
    [8.4, "8 seconds"],
    [59.7, "1 minute"],
    [150, "3 minutes"],
    [3600, "1 hour"],
    [3900, "1 hour 5 min"],
    [7199, "2 hours"],
  ])("%d seconds", (seconds, text) => expect(formatDuration(seconds)).toBe(text));

  test("estimates are rounded up to steps of five seconds", () => {
    expect(formatRemaining(3.2)).toBe("4 seconds");
    expect(formatRemaining(41)).toBe("45 seconds");
    expect(formatRemaining(56)).toBe("1 minute");
  });
});

test.each(languages)("dates fit into a column (%s)", async (code) => {
  await setLanguage(code);
  for (const month of [0, 1, 4, 8, 11]) {
    const date = formatDate(new Date(2028, month, 28, 22, 58).toISOString());
    expect(date.length, date).toBeLessThanOrEqual(22);
  }
});

test("days count from midnight, not in steps of 24 hours", () => {
  const now = new Date(2026, 5, 15, 9, 0);
  const at = (...time: [number, number, number, number]) => new Date(...time).toISOString();
  expect(formatDay(at(2026, 5, 15, 0), now)).toBe("today");
  expect(formatDay(at(2026, 5, 14, 23), now)).toBe("yesterday");
  expect(formatDay(at(2026, 5, 10, 12), now)).toBe("5 days ago");
  expect(formatDay(at(2026, 4, 1, 12), now)).toBe("May 1, 2026");
});
