/** Choosing a language and knowing its writing direction. */

const RIGHT_TO_LEFT = new Set(["ar", "ckb", "dv", "fa", "he", "ps", "sd", "ug", "ur", "yi"]);

/** What is between these has its own direction, that of its first letter. */
export const ISOLATE = "\u2068";
export const END_OF_ISOLATE = "\u2069";

export function direction(language: string): "ltr" | "rtl" {
  return RIGHT_TO_LEFT.has(new Intl.Locale(language).language) ? "rtl" : "ltr";
}

/**
 * The available language that suits the user best. `preferred` is what the
 * system reports, best first, e.g. `["zh-TW", "en-US"]`.
 *
 * A language in another script is no match: somebody who reads traditional
 * Chinese characters should rather get English than simplified ones.
 */
export function bestLanguage(preferred: readonly string[], available: readonly string[]): string {
  for (const tag of preferred) {
    const wanted = parse(tag);
    if (!wanted) continue;
    const candidates = available.filter((language) => {
      const offered = parse(language);
      return offered?.language === wanted.language && offered.script === wanted.script;
    });
    const sameRegion = candidates.find((language) => parse(language)?.region === wanted.region);
    if (sameRegion ?? candidates[0]) return sameRegion ?? candidates[0]!;
  }
  return "en";
}

/** What people who speak a language call it. */
export function nameOfLanguage(code: string): string {
  const name = new Intl.DisplayNames([code], { type: "language" }).of(code) ?? code;
  return name.slice(0, 1).toLocaleUpperCase(code) + name.slice(1);
}

function parse(tag: string): Intl.Locale | null {
  try {
    return new Intl.Locale(tag.replace("_", "-")).maximize();
  } catch {
    return null;
  }
}

/** Name of a language in that language, e.g. "한국어". */
export function nativeName(language: string): string {
  return new Intl.DisplayNames([language], { type: "language" }).of(language) ?? language;
}
