/**
 * A coat and a label colour for each family of archives. At small sizes,
 * a different clasp for each family keeps them distinct in monochrome.
 */
const DYES = {
  yellow: { coat: "#f6bd50", ink: "#203844", clasp: "M7 12H9V15H7Z" },
  indigo: {
    coat: "#7fa7da",
    ink: "#285798",
    clasp: "M5 12H7V15H5ZM9 12H11V15H9Z",
  },
  gromwell: {
    coat: "#b496dc",
    ink: "#5f428d",
    clasp: "M3 12H5V15H3ZM7 12H9V15H7ZM11 12H13V15H11Z",
  },
  persimmon: { coat: "#d98a55", ink: "#8d4a24", clasp: "M5 12H11L8 15Z" },
  red: {
    coat: "#e8848a",
    ink: "#922f43",
    clasp: "M2 12H5V15H2ZM11 12H14V15H11Z",
  },
  jade: { coat: "#54b3a3", ink: "#20615d", clasp: "M6 12H10V15H6Z" },
  mugwort: {
    coat: "#90c179",
    ink: "#3e6539",
    clasp: "M2 12H7V15H2ZM9 12H14V15H9Z",
  },
  stone: {
    coat: "#a1acb6",
    ink: "#425262",
    clasp: "M2 12H4V15H2ZM12 12H14V15H12Z",
  },
};
const FAMILIES = {
  yellow: "zip zipx",
  indigo: "7z sfx",
  gromwell: "rar",
  persimmon: "egg",
  red: "alz",
  // From Unix.
  jade: "tar gz tgz bz2 tbz2 xz txz zst tzst br tbr lz4 lzma tlz lz z taz cpio deb rpm",
  // From the time of DOS, and what is still like it.
  mugwort: "lzh pma arj arc ace zoo bh ha zpaq",
};

function dye(name) {
  const family = Object.keys(FAMILIES).find((dye) => FAMILIES[dye].split(" ").includes(name));
  return DYES[family ?? "stone"];
}

/**
 * Letters are strokes on a grid of 4 × 6. This looks the same on every computer,
 * needs no font, and keeps the label legible even at 32 pixels.
 */
const LETTERS = {
  A: "M0 6V1.5L1.5 0H2.5L4 1.5V6M0 3.8H4",
  B: "M0 0V6H2.8L4 5V4L3 3H0M0 0H2.6L3.7 1V2L3 3",
  C: "M4 0H1L0 1V5L1 6H4",
  D: "M0 0V6H2.5L4 4.5V1.5L2.5 0Z",
  E: "M4 0H0V6H4M0 3H3.2",
  F: "M4 0H0V6M0 3H3.2",
  G: "M4 0H1L0 1V5L1 6H4V3.3H2.5",
  H: "M0 0V6M4 0V6M0 3H4",
  I: "M0 0V6",
  J: "M3.5 0V4.8L2.5 6H1L0 4.8",
  K: "M0 0V6M4 0L0 3.5M1.6 2.2L4 6",
  L: "M0 0V6H3.6",
  M: "M0 6V0L2.3 3.5L4.6 0V6",
  N: "M0 6V0L4 6V0",
  O: "M1 0H3L4 1.2V4.8L3 6H1L0 4.8V1.2Z",
  P: "M0 6V0H3L4 1V2.4L3 3.4H0",
  Q: "M1 0H3L4 1.2V4.8L3 6H1L0 4.8V1.2ZM2.4 4.2L4.2 6.4",
  R: "M0 6V0H3L4 1V2.2L3 3.2H0M2 3.2L4 6",
  S: "M4 0H1L0 1V2L1 3H3L4 4V5L3 6H0",
  T: "M0 0H4M2 0V6",
  U: "M0 0V4.8L1 6H3L4 4.8V0",
  V: "M0 0L2 6L4 0",
  W: "M0 0L1.2 6L2.6 2L4 6L5.2 0",
  X: "M0 0L4 6M4 0L0 6",
  Y: "M0 0L2 3L4 0M2 3V6",
  Z: "M0 0H4L0 6H4",
  0: "M1 0H3L4 1.2V4.8L3 6H1L0 4.8V1.2Z",
  1: "M0 1.2L1.5 0V6",
  2: "M0 1.2L1 0H3L4 1V2.2L0 6H4",
  3: "M0 0H4L2 2.5H3L4 3.5V5L3 6H1L0 5",
  4: "M3 6V0L0 4.3H4",
  5: "M4 0H0V2.6H3L4 3.6V5L3 6H0",
  6: "M3.5 0H2L0 2.5V5L1 6H3L4 5V3.6L3 2.6H0",
  7: "M0 0H4L1.5 6",
  8: "M1 0H3L4 1V2L3 3H1L0 4V5L1 6H3L4 5V4L3 3M1 3L0 2V1L1 0",
  9: "M4 2.8H1L0 1.8V1L1 0H3L4 1V3.5L2 6H.5",
};
const WIDTHS = { I: 0, J: 3.5, L: 3.6, M: 4.6, W: 5.2, 1: 1.5 };

/** Strokes of a word, centred in a box. */
function word(text, { x, y, width, height, weight }) {
  const letters = [...text];
  const gap = weight * 1.85;
  const own = letters.reduce((sum, letter) => sum + (WIDTHS[letter] ?? 4), 0);
  const gaps = gap * (letters.length - 1);
  const down = (height - weight) / 6;
  const across = Math.min(down * 1.1, (width - weight - gaps) / own);
  let left = x + (width - own * across - gaps) / 2;
  const path = letters.map((letter) => {
    // The numbers are scaled, not the drawing, so that all strokes are equally thick.
    const px = (value) => +(left + value * across).toFixed(1);
    const py = (value) => +(y + weight / 2 + value * down).toFixed(1);
    const strokes = LETTERS[letter].replace(/([MLHV])([^MLHVZ]+)/g, (_, step, numbers) => {
      const [a, b] = numbers.split(" ").map(Number);
      if (step === "H") return `H${px(a)}`;
      if (step === "V") return `V${py(a)}`;
      return `${step}${px(a)} ${py(b)}`;
    });
    left += (WIDTHS[letter] ?? 4) * across + gap;
    return strokes;
  });
  return path.join("");
}

/** A fawn with the archive extension on a label. */
export function badge(name) {
  const { coat, ink } = dye(name);
  const box = { x: 32, y: 151, width: 192, height: 75, weight: name.length > 3 ? 13 : 17 };
  const letters = word(name.toUpperCase(), box);
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
  <g transform="translate(32 -10) scale(1.6)">
    <path fill="${coat}" d="M37 42C24 47 4 40 1 25C0 18 6 16 13 17C27 19 38 29 41 38ZM83 42C96 47 116 40 119 25C120 18 114 16 107 17C93 19 82 29 79 38Z"/>
    <path fill="#fff6e9" opacity=".75" d="M33 38C23 40 11 35 8 26C7 22 11 22 15 23C24 25 31 31 33 38ZM87 38C97 40 109 35 112 26C113 22 109 22 105 23C96 25 89 31 87 38Z"/>
    <path fill="${coat}" d="M60 17C82 17 97 33 97 55C97 78 80 91 60 91C40 91 23 78 23 55C23 33 38 17 60 17Z"/>
    <path fill="${coat}" d="M52 20Q52 10 61 8Q59 13 63 14Q66 11 70 12Q70 18 64 21Z"/>
    <g fill="#fff6e9">
      <ellipse cx="60" cy="29" rx="3" ry="4"/>
      <ellipse cx="48" cy="33" rx="3" ry="3.8" transform="rotate(-24 48 33)"/>
      <ellipse cx="72" cy="33" rx="3" ry="3.8" transform="rotate(24 72 33)"/>
      <ellipse cx="60" cy="74" rx="17" ry="13"/>
    </g>
    <g fill="#33241d">
      <ellipse cx="41" cy="55" rx="6.5" ry="8"/>
      <ellipse cx="79" cy="55" rx="6.5" ry="8"/>
      <path d="M52 67Q52 63 60 63T68 67Q67 72 60 73Q53 72 52 67Z"/>
    </g>
    <g fill="#fff">
      <circle cx="43" cy="52" r="2.4"/>
      <circle cx="81" cy="52" r="2.4"/>
    </g>
  </g>
  <rect x="16" y="134" width="224" height="109" rx="26" fill="${ink}"/>
  <path fill="none" stroke="#fff" stroke-width="${box.weight}" stroke-linecap="round" stroke-linejoin="round" d="${letters}"/>
</svg>
`;
}

/** Below 28 pixels the coat and the clasp replace the extension. */
export function smallBadge(name) {
  const { coat, ink, clasp } = dye(name);
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <path fill="${coat}" d="M5 5.5Q2 6.5 .5 4Q0 2 2 2Q4.5 2 6 4ZM11 5.5Q14 6.5 15.5 4Q16 2 14 2Q11.5 2 10 4Z"/>
  <path fill="${coat}" d="M8 1.5C11.5 1.5 13.5 4 13.5 7.5V12H2.5V7.5C2.5 4 4.5 1.5 8 1.5ZM7 2Q7 .5 8.5 0Q8.5 1 9.5 .8L9 2Z"/>
  <path fill="#fff6e9" d="M8 2.5Q8.8 4 8 4.5Q7.2 4 8 2.5ZM8 8Q10.5 8 10.5 10.5V12H5.5V10.5Q5.5 8 8 8Z"/>
  <g fill="#33241d">
    <ellipse cx="5" cy="7" rx="1" ry="1.4"/><ellipse cx="11" cy="7" rx="1" ry="1.4"/>
    <ellipse cx="8" cy="9.5" rx="1.3" ry="1"/>
  </g>
  <rect fill="${ink}" x="1" y="11" width="14" height="5" rx="1.5"/>
  <path fill="#fff1d4" d="M2 12H14V15H2Z"/>
  <path fill="${ink}" d="${clasp}"/>
</svg>
`;
}
