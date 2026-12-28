/** Which files are shown as thumbnails, and how large. */
import type { Platform, Row } from "$lib/api/types";

/** The backend converts PSD and TIFF thumbnails for the web view. */
const EVERYWHERE = "jpg jpeg jpe jfif png apng gif webp avif bmp ico svg psd tif tiff".split(" ");
/** What WebKit can show with the help of macOS. */
const ON_MAC = "heic heif".split(" ");

export function isPicture(row: Row, platform: Platform): boolean {
  if (row.folder || row.kind !== "image") return false;
  const end = row.name.slice(row.name.lastIndexOf(".") + 1).toLowerCase();
  return EVERYWHERE.includes(end) || (platform === "macos" && ON_MAC.includes(end));
}

/** Ignore incidental icons in small folders. Unsupported formats stay icons. */
export function mostlyPictures(rows: readonly Row[], platform: Platform): boolean {
  const threshold = Math.max(3, Math.floor(rows.length / 2) + 1);
  let pictures = 0;
  for (const row of rows) {
    if (isPicture(row, platform) && ++pictures >= threshold) return true;
  }
  return false;
}

/** Sides of the squares, in pixels. */
const SIZES = [72, 96, 120, 144, 176, 216, 264, 320];
const USUAL_SIZE = 144;

/** The next size in this direction, or the usual one for 0. */
export function resize(size: number, step: 1 | 0 | -1): number {
  if (step === 0) return USUAL_SIZE;
  const larger = SIZES.filter((s) => s > size);
  const smaller = SIZES.filter((s) => s < size);
  return (step > 0 ? larger[0] : smaller.at(-1)) ?? size;
}

/**
 * How large a thumbnail is made, in physical pixels. There are only a few such sizes, so
 * that not every step makes all of them again.
 */
export function resolution(size: number, density: number): number {
  const needed = size * density;
  return [160, 320, 640].find((side) => side >= needed) ?? 960;
}
