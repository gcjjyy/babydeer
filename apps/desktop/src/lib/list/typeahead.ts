/**
 * Finding a row by typing the beginning of its name.
 *
 * With the Korean keyboard switched on, every key gives a single letter such as
 * ㅈ. Names are therefore taken apart into the letters one would type, and the
 * first consonants alone are enough: ㅈㅈ finds 제주.
 */
const PAUSE = 700;

const FIRST = "ㄱㄲㄴㄷㄸㄹㅁㅂㅃㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎ";
const VOWELS = "ㅏ ㅐ ㅑ ㅒ ㅓ ㅔ ㅕ ㅖ ㅗ ㅗㅏ ㅗㅐ ㅗㅣ ㅛ ㅜ ㅜㅓ ㅜㅔ ㅜㅣ ㅠ ㅡ ㅡㅣ ㅣ".split(
  " ",
);
const LAST =
  " ㄱ ㄲ ㄱㅅ ㄴ ㄴㅈ ㄴㅎ ㄷ ㄹ ㄹㄱ ㄹㅁ ㄹㅂ ㄹㅅ ㄹㅌ ㄹㅍ ㄹㅎ ㅁ ㅂ ㅂㅅ ㅅ ㅆ ㅇ ㅈ ㅊ ㅋ ㅌ ㅍ ㅎ".split(
    " ",
  );

/** The letters of the keys when the browser only says that Hangul is typed. */
const KEYBOARD: Record<string, string> = Object.fromEntries(
  [..."QWERTYUIOPASDFGHJKLZXCVBNM"].map((key, i) => [
    `Key${key}`,
    "ㅂㅈㄷㄱㅅㅛㅕㅑㅐㅔㅁㄴㅇㄹㅎㅗㅓㅏㅣㅋㅌㅊㅍㅠㅜㅡ"[i]!,
  ]),
);

/** The letter a key press stands for, or null if it is not one. */
export function typedLetter(event: KeyboardEvent): string | null {
  if (event.ctrlKey || event.metaKey || event.altKey) return null;
  if (event.key === "Process") return KEYBOARD[event.code] ?? null;
  return [...event.key].length === 1 ? event.key.toLowerCase() : null;
}

/** "제주.zip" → "ㅈㅔㅈㅜ.zip" */
export function lettersOf(text: string): string {
  return replaceSyllables(
    text,
    (first, vowel, last) => FIRST[first]! + VOWELS[vowel]! + LAST[last]!,
  );
}

/** "제주.zip" → "ㅈㅈ.zip" */
export function consonantsOf(text: string): string {
  return replaceSyllables(text, (first) => FIRST[first]!);
}

function replaceSyllables(
  text: string,
  letters: (first: number, vowel: number, last: number) => string,
): string {
  return text.normalize("NFC").replace(/[가-힣]/g, (syllable) => {
    const n = syllable.charCodeAt(0) - 0xac00;
    return letters(Math.floor(n / 588), Math.floor((n % 588) / 28), n % 28);
  });
}

export function matches(name: string, typed: string): boolean {
  const text = name.toLowerCase();
  if (!/[ㄱ-ㅣ]/.test(typed)) return text.startsWith(typed);
  return lettersOf(text).startsWith(typed) || consonantsOf(text).startsWith(typed);
}

/** Collects letters as long as they follow each other quickly. */
export class Typeahead {
  #typed = "";
  #at = -Infinity;

  /** A search is under way, so that a space belongs to the name. */
  get active(): boolean {
    return this.#typed !== "" && performance.now() - this.#at < PAUSE;
  }

  /**
   * Adds a letter. The search begins at the current row, or after it if this is
   * the first letter: typing "a" again and again visits all names with "a".
   */
  type(letter: string): { typed: string; skipCurrent: boolean } {
    const more = this.active;
    this.#at = performance.now();
    const again = more && [...this.#typed].every((typed) => typed === letter);
    this.#typed = more && !again ? this.#typed + letter : letter;
    return { typed: this.#typed, skipCurrent: !more || again };
  }
}
