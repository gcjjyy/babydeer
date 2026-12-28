/** Sorting lists of any length without blocking the window. */
import { Slices } from "./slices";

/** Runs of this length are sorted in one go. */
const RUN = 512;
/** Above this number of names a shortcut replaces the exact comparison. */
const MANY = 5000;

/**
 * Indices from 0 to `length` in the order given by `compare`: a merge sort that
 * takes a break every few milliseconds. Short lists are sorted without a break,
 * so nothing flickers.
 */
export async function sortIndices(
  length: number,
  compare: (a: number, b: number) => number,
  signal?: AbortSignal,
): Promise<Uint32Array> {
  const slices = new Slices(signal);
  let from = new Uint32Array(length);
  let to = new Uint32Array(length);
  for (let i = 0; i < length; i++) from[i] = i;

  for (let start = 0; start < length; start += RUN) {
    from.subarray(start, start + RUN).sort(compare);
    if (slices.over) await slices.rest();
  }
  for (let width = RUN; width < length; width *= 2) {
    for (let start = 0; start < length; start += 2 * width) {
      const middle = Math.min(start + width, length);
      const end = Math.min(middle + width, length);
      let left = start;
      let right = middle;
      for (let target = start; target < end; target++) {
        const takeLeft = right >= end || (left < middle && compare(from[left]!, from[right]!) <= 0);
        to[target] = takeLeft ? from[left++]! : from[right++]!;
        if ((target & 1023) === 0 && slices.over) await slices.rest();
      }
    }
    [from, to] = [to, from];
  }
  return from;
}

/**
 * The rank of each name in natural order: "2.jpg" before "10.jpg", and
 * everything else as the language wants it.
 */
export async function rankNames(
  names: readonly string[],
  language: string,
  signal?: AbortSignal,
): Promise<Uint32Array> {
  const collator = new Intl.Collator(language, { numeric: true });
  let compare = (a: number, b: number) => collator.compare(names[a]!, names[b]!);

  const keys = names.length > MANY ? await sortKeys(names, collator, signal) : null;
  if (keys) {
    const exact = compare;
    compare = (a, b) => (keys[a]! < keys[b]! ? -1 : keys[a]! > keys[b]! ? 1 : exact(a, b));
  }

  const order = await sortIndices(names.length, compare, signal);
  const ranks = new Uint32Array(names.length);
  order.forEach((index, rank) => (ranks[index] = rank));
  return ranks;
}

/**
 * `Intl.Collator` needs seconds for 200 000 names. Names of ASCII characters
 * and Hangul syllables can be turned into strings whose plain comparison gives
 * the same order in a fraction of the time, letter pairs that some languages
 * treat as one letter excepted. Null if a name has other characters.
 */
async function sortKeys(
  names: readonly string[],
  collator: Intl.Collator,
  signal?: AbortSignal,
): Promise<string[] | null> {
  const slices = new Slices(signal);
  const codes = asciiCodes(collator);
  const keys: string[] = [];
  for (const name of names) {
    const key = sortKey(name, codes);
    if (key === null) return null;
    keys.push(key);
    if ((keys.length & 255) === 0 && slices.over) await slices.rest();
  }
  return keys;
}

const DIGIT_0 = 48;
const DIGIT_9 = 57;
/** Numbers sort by their length first; the codes from here on express it. */
const NUMBERS = 0x80;
const LONGEST_NUMBER = 0x7f;
const HANGUL_FIRST = 0xac00;
const HANGUL_LAST = 0xd7a3;

/** For each ASCII character a code that sorts like the character. */
function asciiCodes(collator: Intl.Collator): Uint16Array {
  const { locale } = collator.resolvedOptions();
  const letters = new Intl.Collator(locale, { sensitivity: "base" });
  // Korean sorts Hangul before Latin letters, other languages after them.
  const afterNumbers = letters.compare("가", "a") < 0 ? HANGUL_LAST + 1 : NUMBERS + LONGEST_NUMBER;

  const codes = new Uint16Array(128);
  const characters = Array.from({ length: 95 }, (_, i) => String.fromCharCode(32 + i));
  characters.sort(letters.compare);
  let previous = "";
  let code = 1;
  for (const character of characters) {
    if (letters.compare(previous, character) !== 0) code += 1;
    const isLetter = letters.compare(character, "9") > 0;
    codes[character.charCodeAt(0)] = code + (isLetter ? afterNumbers : 0);
    previous = character;
  }
  return codes;
}

function sortKey(name: string, codes: Uint16Array): string | null {
  let key = "";
  for (let i = 0; i < name.length; i++) {
    const char = name.charCodeAt(i);
    if (char >= DIGIT_0 && char <= DIGIT_9) {
      const start = i;
      while (name.charCodeAt(i + 1) >= DIGIT_0 && name.charCodeAt(i + 1) <= DIGIT_9) i++;
      const digits = name.slice(start, i + 1).replace(/^0+(?=.)/, "");
      if (digits.length > LONGEST_NUMBER) return null;
      key += String.fromCharCode(NUMBERS + digits.length) + digits;
    } else if (char >= HANGUL_FIRST && char <= HANGUL_LAST) {
      key += name[i];
    } else {
      const code = codes[char];
      if (!code) return null;
      key += String.fromCharCode(code);
    }
  }
  return key;
}
