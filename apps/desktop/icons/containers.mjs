/** The files Windows and macOS want: one icon in many sizes. */
import { Buffer } from "node:buffer";

/**
 * A picture in one size.
 * @typedef {{ size: number, png: Buffer, rgba: Uint8Array }} Picture
 */

/** @param {Picture[]} pictures */
export function ico(pictures) {
  const directory = Buffer.alloc(6 + 16 * pictures.length);
  directory.writeUInt16LE(1, 2);
  directory.writeUInt16LE(pictures.length, 4);
  // Old programs cannot read PNG in icons. It is worth it where it saves a lot.
  const images = pictures.map((picture) => (picture.size < 64 ? bitmap(picture) : picture.png));
  let offset = directory.length;
  for (const [i, { size }] of pictures.entries()) {
    const at = 6 + 16 * i;
    directory.writeUInt8(size % 256, at);
    directory.writeUInt8(size % 256, at + 1);
    directory.writeUInt16LE(1, at + 4);
    directory.writeUInt16LE(32, at + 6);
    directory.writeUInt32LE(images[i].length, at + 8);
    directory.writeUInt32LE(offset, at + 12);
    offset += images[i].length;
  }
  return Buffer.concat([directory, ...images]);
}

/** Lines from bottom to top, as BGRA, followed by a mask of what can be seen. */
function bitmap({ size, rgba }) {
  const header = Buffer.alloc(40);
  header.writeUInt32LE(40, 0);
  header.writeInt32LE(size, 4);
  header.writeInt32LE(size * 2, 8);
  header.writeUInt16LE(1, 12);
  header.writeUInt16LE(32, 14);
  const colors = Buffer.alloc(size * size * 4);
  const maskLine = Math.ceil(size / 32) * 4;
  const mask = Buffer.alloc(maskLine * size);
  for (let y = 0; y < size; y++) {
    const line = size - 1 - y;
    for (let x = 0; x < size; x++) {
      const [r, g, b, a] = rgba.subarray((y * size + x) * 4);
      colors.set([b, g, r, a], (line * size + x) * 4);
      if (a === 0) mask[line * maskLine + (x >> 3)] |= 0x80 >> (x & 7);
    }
  }
  return Buffer.concat([header, colors, mask]);
}

/** 16 pixels on a screen with twice the resolution are 32, but another type. */
const APPLE_TYPES = {
  16: ["ic04"],
  32: ["ic05", "ic11"],
  64: ["ic12"],
  128: ["ic07"],
  256: ["ic08", "ic13"],
  512: ["ic09", "ic14"],
  1024: ["ic10"],
};
export const APPLE_SIZES = Object.keys(APPLE_TYPES).map(Number);

/** @param {Picture[]} pictures */
export function icns(pictures) {
  const chunks = pictures.flatMap((picture) =>
    APPLE_TYPES[picture.size].map((type) =>
      // These two were made for raw colours. Some versions of macOS show noise for PNG.
      chunk(type, type === "ic04" || type === "ic05" ? argb(picture) : picture.png),
    ),
  );
  return chunk("icns", Buffer.concat(chunks));
}

function chunk(type, data) {
  const header = Buffer.alloc(8);
  header.write(type, "latin1");
  header.writeUInt32BE(data.length + 8, 4);
  return Buffer.concat([header, data]);
}

/** All values of alpha, then those of red, green and blue, each shortened. */
function argb({ rgba }) {
  const planes = [3, 0, 1, 2].map((channel) => shorten(rgba.filter((_, i) => i % 4 === channel)));
  return Buffer.concat([Buffer.from("ARGB"), ...planes]);
}

/** Replaces 3 to 130 equal bytes by a number and the byte; others are counted. */
function shorten(bytes) {
  const out = [];
  let single = [];
  const flush = () => {
    if (single.length) out.push(single.length - 1, ...single);
    single = [];
  };
  for (let i = 0; i < bytes.length;) {
    let run = 1;
    while (run < 130 && bytes[i + run] === bytes[i]) run++;
    if (run >= 3) {
      flush();
      out.push(run + 125, bytes[i]);
      i += run;
    } else {
      single.push(bytes[i++]);
      if (single.length === 128) flush();
    }
  }
  flush();
  return Buffer.from(out);
}
