import { describe, expect, test } from "vitest";
import { parseChecksum, writeChecksums } from "./checksums";

const SHA256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const MD5 = "d41d8cd98f00b204e9800998ecf8427e";

describe("a pasted checksum", () => {
  test("is found in everything that is usually copied with it", () => {
    for (const text of [
      SHA256,
      ` ${SHA256.toUpperCase()}\n`,
      `sha256:${SHA256}`,
      `${SHA256} *setup.exe`,
      `SHA256 (deadbeef.zip) = ${SHA256}`,
      SHA256.match(/.{4}/g)!.join(" "),
    ]) {
      expect(parseChecksum(text)?.value, text).toBe(SHA256);
    }
  });

  test("says by its length which algorithms are possible", () => {
    expect(parseChecksum(SHA256)?.algorithms).toEqual(["sha256", "blake3", "sha3-256"]);
    expect(parseChecksum(MD5)?.algorithms).toEqual(["md5"]);
    expect(parseChecksum("cbf4-3926")?.algorithms).toEqual(["crc32"]);
  });

  test("is not found in anything else", () => {
    for (const text of ["", "setup.exe", MD5.slice(1), "not a checksum"]) {
      expect(parseChecksum(text), text).toBeNull();
    }
  });
});

test("copied checksums can be checked by other programs", () => {
  const lines = [
    { name: "a.zip", values: { sha256: SHA256, md5: MD5 } },
    { name: "locked.db", values: { sha256: null, md5: null } },
  ];
  expect(writeChecksums(lines, ["sha256"])).toBe(`${SHA256}  a.zip`);
  expect(writeChecksums(lines, ["sha256", "md5"])).toBe(
    `SHA256 (a.zip) = ${SHA256}\nMD5 (a.zip) = ${MD5}`,
  );
});
