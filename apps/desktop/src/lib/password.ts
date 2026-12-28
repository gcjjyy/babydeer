/** How good a new password is. */

export type Strength = "weak" | "fair" | "strong";

/** What everybody tries first. */
const POPULAR =
  /pass(word)?|1234|qwer|asdf|admin|letmein|iloveyou|welcome|dragon|monkey|비밀번호/gi;

/** Characters somebody has to try, once a password contains one of a kind. */
const KINDS: [RegExp, count: number][] = [
  [/[a-z]/, 26],
  [/[A-Z]/, 26],
  [/\d/, 10],
  [/[^a-zA-Z\d\u0080-\uffff]/, 32],
  [/[\u0080-\uffff]/, 400],
];

/**
 * A rough guess how long a password withstands, from the number of bits somebody has to
 * guess: few for a letter within a word, hardly any for "aaa" and "789".
 */
export function strengthOf(password: string): Strength {
  const rest = password.replace(POPULAR, "a");
  const size = KINDS.reduce((sum, [kind, count]) => sum + (kind.test(rest) ? count : 0), 2);
  let bits = 0;
  let previous = "";
  for (const character of rest) {
    const step = character.codePointAt(0)! - (previous.codePointAt(0) ?? -9);
    if (Math.abs(step) <= 1) bits += 1;
    else if (/[a-zA-Z][a-z]/.test(previous + character)) bits += 2.5;
    else if (/[\u0080-\uffff]{2}/.test(previous + character)) bits += 5;
    else bits += Math.log2(size);
    previous = character;
  }
  return bits < 45 ? "weak" : bits < 70 ? "fair" : "strong";
}

/**
 * What to say about a new password, as a key for the texts. Whether others can use it is
 * more important than how good it is.
 */
export function hintFor(password: string, asciiOnly = false) {
  if (password === "") return undefined;
  if (asciiOnly && /[^ -~]/.test(password)) return "errors.password_not_ascii";
  return `create.strength_${strengthOf(password)}` as const;
}
