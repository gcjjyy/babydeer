/** File names as they look when they are read with the wrong encoding. */

/** What the browser can decode, by the identifiers Baby Deer uses. */
const DECODERS: Record<string, string> = {
  cp949: "euc-kr",
  cp932: "shift_jis",
  cp936: "gbk",
  cp950: "big5",
  "windows-1252": "windows-1252",
  cp866: "ibm866",
  "utf-8": "utf-8",
};

let toKorean: Map<string, [number, number]> | null = null;

/** Browsers can only decode CP949, so the table is built by decoding everything. */
function koreanBytes(text: string): Uint8Array<ArrayBuffer> {
  if (!toKorean) {
    toKorean = new Map();
    const decoder = new TextDecoder("euc-kr");
    for (let lead = 0x81; lead <= 0xfd; lead++) {
      for (let trail = 0x41; trail <= 0xfe; trail++) {
        const char = decoder.decode(Uint8Array.of(lead, trail));
        if (char.length === 1 && char !== "\ufffd") toKorean.set(char, [lead, trail]);
      }
    }
  }
  const table = toKorean;
  return Uint8Array.from(
    [...text].flatMap((char) => table.get(char) ?? [Math.min(char.charCodeAt(0), 0x7f)]),
  );
}

/** A Korean name stored as CP949 and read with another encoding. */
export function misread(name: string, encoding: string): string {
  const label = DECODERS[encoding];
  if (!label || encoding === "cp949") return name;
  return new TextDecoder(label).decode(koreanBytes(name));
}

/** Encodings worth offering for an old Korean archive, best first. */
export const CANDIDATES = ["cp949", "cp932", "cp936", "cp950", "windows-1252", "cp866"];
