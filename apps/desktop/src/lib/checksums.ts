/** Checksums as people write and paste them. */
import { ALGORITHMS, type Algorithm } from "./api/types";

/** Hexadecimal digits of a value. */
const DIGITS: Record<Algorithm, number> = {
  sha256: 64,
  sha512: 128,
  sha1: 40,
  md5: 32,
  crc32: 8,
  blake3: 64,
  "sha3-256": 64,
  xxh3: 16,
};

const NAMES: Record<Algorithm, string> = {
  sha256: "SHA-256",
  sha512: "SHA-512",
  sha1: "SHA-1",
  md5: "MD5",
  crc32: "CRC-32",
  blake3: "BLAKE3",
  "sha3-256": "SHA3-256",
  xxh3: "XXH3",
};

export function algorithmName(algorithm: Algorithm): string {
  return NAMES[algorithm];
}

export function digitsOf(algorithm: Algorithm): number {
  return DIGITS[algorithm];
}

export interface Pasted {
  value: string;
  /** Those with values of this length, the usual one first. */
  algorithms: Algorithm[];
}

/**
 * Finds the checksum in what somebody has pasted: the bare value, in capitals or in
 * groups, or a line such as "e3b0…b855 *setup.exe" or "SHA256 (setup.exe) = e3b0…b855".
 */
export function parseChecksum(text: string): Pasted | null {
  const words = text.match(/[0-9a-f]{8,}/gi) ?? [];
  // A name can contain something that looks like a short checksum.
  const candidates = [text.replace(/[\s:-]/g, ""), ...words.sort((a, b) => b.length - a.length)];
  for (const candidate of candidates) {
    if (!/^[0-9a-f]+$/i.test(candidate)) continue;
    const algorithms = ALGORITHMS.filter((algorithm) => DIGITS[algorithm] === candidate.length);
    if (algorithms.length > 0) return { value: candidate.toLowerCase(), algorithms };
  }
  return null;
}

export interface Line {
  name: string;
  values: Partial<Record<Algorithm, string | null>>;
}

/** Text that sha256sum and its relatives can check, for the clipboard. */
export function writeChecksums(lines: readonly Line[], algorithms: readonly Algorithm[]): string {
  return lines
    .flatMap(({ name, values }) =>
      algorithms.flatMap((algorithm) => {
        const value = values[algorithm];
        if (!value) return [];
        if (algorithms.length === 1) return [`${value}  ${name}`];
        return [`${NAMES[algorithm].replace("-", "")} (${name}) = ${value}`];
      }),
    )
    .join("\n");
}
