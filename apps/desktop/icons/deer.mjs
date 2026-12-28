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
  persimmon: { coat: "#db7846", ink: "#8d4024", clasp: "M5 12H11L8 15Z" },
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
  mugwort: "lzh arj ace zoo bh ha zpaq",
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
  const box = { x: 32, y: 149, width: 192, height: 75, weight: name.length > 3 ? 13 : 17 };
  const letters = word(name.toUpperCase(), box);
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
  <rect x="16" y="97" width="224" height="146" rx="26" fill="${ink}"/>
  <path fill="${coat}" d="M87 56Q65 20 20 26Q5 27 10 43Q23 85 69 86ZM169 56Q191 20 236 26Q251 27 246 43Q233 85 187 86Z"/>
  <path fill="#fff1d4" d="M27 41Q54 40 76 59L61 73Q39 68 27 41ZM229 41Q202 40 180 59L195 73Q217 68 229 41Z"/>
  <path fill="${coat}" d="M55 90C55 54 82 29 111 26Q108 20 101 16Q94 8 105 8Q118 8 128 17Q135 8 146 6Q154 5 150 12Q146 19 145 26C174 29 201 54 201 90Q169 112 128 112Q87 112 55 90Z"/>
  <g fill="#fff1d4">
    <ellipse cx="128" cy="42" rx="6.5" ry="9"/>
    <circle cx="109" cy="55" r="6"/>
    <circle cx="147" cy="55" r="6"/>
    <path d="M55 90Q79 108 106 97Q128 82 150 97Q177 108 201 90C201 110 177 111 159 124Q128 146 97 124C79 111 55 110 55 90Z"/>
  </g>
  <g fill="#203844">
    <ellipse cx="91" cy="81" rx="11" ry="14"/>
    <ellipse cx="165" cy="81" rx="11" ry="14"/>
    <path d="M112 109C112 98 144 98 144 109Q144 118 128 122Q112 118 112 109Z"/>
  </g>
  <path fill="none" stroke="#fffaec" stroke-width="${box.weight}" stroke-linecap="round" stroke-linejoin="round" d="${letters}"/>
</svg>
`;
}

/** Below 28 pixels the coat and the clasp replace the extension. */
export function smallBadge(name) {
  const { coat, ink, clasp } = dye(name);
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <rect fill="${ink}" x="1" y="8" width="14" height="8" rx="2"/>
  <path fill="${coat}" d="M5.5 3Q3.5 1.5 1 2Q0 2 .5 3.5Q1 6 3 6.5L2.5 8H13.5L13 6.5Q15 6 15.5 3.5Q16 2 15 2Q12.5 1.5 10.5 3L9 2L9.5 1Q9 0 8 1.5Q7 0 6 .5L6.5 2Z"/>
  <path fill="#fff1d4" d="M2 3Q4 3 4.5 4L3.5 5.5ZM14 3Q12 3 11.5 4L12.5 5.5ZM8 3Q10 5.5 8 5.5Q6 5.5 8 3ZM2.5 8Q5 9 8 7.5Q11 9 13.5 8Q13.5 10 10 11.5H6Q2.5 10 2.5 8Z"/>
  <g fill="#203844">
    <ellipse cx="5.5" cy="7" rx="1" ry="1.5"/><ellipse cx="10.5" cy="7" rx="1" ry="1.5"/>
    <path d="M6.5 9.5Q8 8.5 9.5 9.5Q9 11 8 11Q7 11 6.5 9.5Z"/>
  </g>
  <path fill="#fff1d4" d="M2 12H14V15H2Z"/>
  <path fill="${ink}" d="${clasp}"/>
</svg>
`;
}
