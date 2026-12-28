/** Names of the encodings file names can be stored in. */
import { t, type Key } from "./i18n/index.svelte";

/** The languages or scripts an encoding is for. */
const NAMES: Record<string, Key> = {
  "utf-8": "encodings.unicode",
  cp949: "encodings.korean",
  cp932: "encodings.japanese",
  "euc-jp": "encodings.japanese",
  cp936: "encodings.simplifiedChinese",
  gb18030: "encodings.simplifiedChinese",
  cp950: "encodings.traditionalChinese",
  cp437: "encodings.western",
  cp850: "encodings.western",
  cp858: "encodings.western",
  "windows-1252": "encodings.western",
  macintosh: "encodings.western",
  cp852: "encodings.central",
  "windows-1250": "encodings.central",
  cp865: "encodings.nordic",
  cp861: "encodings.icelandic",
  cp775: "encodings.baltic",
  "windows-1257": "encodings.baltic",
  cp860: "encodings.portuguese",
  cp863: "encodings.canadianFrench",
  cp855: "encodings.cyrillic",
  cp866: "encodings.cyrillic",
  "windows-1251": "encodings.cyrillic",
  "koi8-r": "encodings.cyrillic",
  "koi8-u": "encodings.cyrillic",
  cp737: "encodings.greek",
  cp869: "encodings.greek",
  "windows-1253": "encodings.greek",
  cp857: "encodings.turkish",
  "windows-1254": "encodings.turkish",
  cp862: "encodings.hebrew",
  "windows-1255": "encodings.hebrew",
  cp864: "encodings.arabic",
  "windows-1256": "encodings.arabic",
  "windows-874": "encodings.thai",
  "windows-1258": "encodings.vietnamese",
};

/** For example "Korean (CP949)". */
export function encodingName(encoding: string): string {
  const code = encoding.startsWith("windows-")
    ? encoding.replace("windows", "Windows")
    : encoding.toUpperCase();
  const name = NAMES[encoding];
  return name ? t("encodings.withCode", { name: t(name), code }) : code;
}
