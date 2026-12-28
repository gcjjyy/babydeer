/** Sizes, numbers, dates and durations in the language of the interface. */
import { isolate, language, t } from "./index.svelte";

const UNITS = ["bytes", "kilobytes", "megabytes", "gigabytes", "terabytes", "petabytes"] as const;
export type Unit = (typeof UNITS)[number];

/**
 * Splits bytes into a number below 1000 and a unit; units are powers of 1024.
 * What would need four digits moves on to the next unit, so that columns stay
 * narrow: 1010 KB becomes 0.986 MB.
 */
export function splitSize(bytes: number): { value: number; unit: Unit } {
  let value = bytes;
  let unit = 0;
  while (unit < UNITS.length - 1 && (unit === 0 ? value >= 1024 : value >= 999.5)) {
    value /= 1024;
    unit += 1;
  }
  return { value, unit: UNITS[unit]! };
}

/** `1.24 GB`: up to three significant digits, powers of 1024. Empty if unknown. */
export function formatSize(bytes: number | null): string {
  return sizeWith(bytes, 1);
}

/** Always three digits, as in `5.50 MB`, so that numbers in a column line up. */
export function formatSizeInColumn(bytes: number | null): string {
  return sizeWith(bytes, 3);
}

function sizeWith(bytes: number | null, minimumSignificantDigits: number): string {
  if (bytes === null) return "";
  const { value, unit } = splitSize(bytes);
  const format = numberFormat(
    unit === "bytes" ? {} : { minimumSignificantDigits, maximumSignificantDigits: 3 },
  );
  return isolate(t(`units.${unit}`, { value: format(value) }));
}

export function formatNumber(value: number): string {
  return numberFormat({})(value);
}

/** `62%`, but never "0%" for something that is there or "100%" if something is missing. */
export function formatPercent(ratio: number): string {
  const style = "percent";
  if (ratio > 0 && ratio < 0.01) {
    return numberFormat({ style, maximumSignificantDigits: 1 })(ratio);
  }
  if (ratio > 0.99 && ratio < 1) {
    return numberFormat({ style, maximumFractionDigits: 1 })(Math.min(ratio, 0.999));
  }
  return numberFormat({ style, maximumFractionDigits: 0 })(ratio);
}

export function formatSpeed(bytesPerSecond: number): string {
  return isolate(t("units.perSecond", { size: formatSize(bytesPerSecond) }));
}

/** Where the names of months would not fit into a column: "30 de dez. de 2026". */
const IN_DIGITS = ["pt-BR", "zh-CN", "zh-TW", "ru", "uk"];

/** Date and time of a file. Empty if unknown. */
export function formatDate(time: string | null): string {
  if (time === null) return "";
  if (!IN_DIGITS.includes(language())) {
    return dateFormat({ dateStyle: "medium", timeStyle: "short" })(time);
  }
  const [two, year] = ["2-digit", "numeric"] as const;
  return dateFormat({ year, month: two, day: two, hour: two, minute: two })(time);
}

/** "today", "yesterday", "5 days ago"; the date if it was more than a week ago. */
export function formatDay(time: string, now = new Date()): string {
  const days = Math.round((startOfDay(now) - startOfDay(new Date(time))) / 86_400_000);
  if (days < 0 || days > 7) return dateFormat({ dateStyle: "medium" })(time);
  return new Intl.RelativeTimeFormat(language(), { numeric: "auto" }).format(-days, "day");
}

function startOfDay(date: Date): number {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
}

/** How long something took: "8 seconds", "3 minutes", "1 hour", "1 hour 5 min". */
export function formatDuration(seconds: number): string {
  const whole = Math.max(1, Math.round(seconds));
  if (whole < 60) return t("units.seconds", { count: whole });
  const minutes = Math.round(whole / 60);
  if (minutes < 60) return t("units.minutes", { count: minutes });
  const count = Math.floor(minutes / 60);
  if (minutes % 60 === 0) return t("units.fullHours", { count });
  return t("units.hours", { count, minutes: minutes % 60 });
}

/**
 * How long something will take. Estimates jump around; steps of five seconds
 * are as exact as they are.
 */
export function formatRemaining(seconds: number): string {
  return formatDuration(seconds > 10 ? Math.ceil(seconds / 5) * 5 : Math.ceil(seconds));
}

// Creating an Intl object takes much longer than using it.
const cache = new Map<string, Intl.NumberFormat | Intl.DateTimeFormat>();

function numberFormat(options: Intl.NumberFormatOptions): (value: number) => string {
  const key = `n${language()}${JSON.stringify(options)}`;
  let format = cache.get(key) as Intl.NumberFormat | undefined;
  if (!format) cache.set(key, (format = new Intl.NumberFormat(language(), options)));
  return (value) => format.format(value);
}

function dateFormat(options: Intl.DateTimeFormatOptions): (time: string) => string {
  const key = `d${language()}${JSON.stringify(options)}`;
  let format = cache.get(key) as Intl.DateTimeFormat | undefined;
  if (!format) cache.set(key, (format = new Intl.DateTimeFormat(language(), options)));
  return (time) => format.format(new Date(time));
}
