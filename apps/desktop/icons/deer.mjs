/**
 * Archive icons use a different coat for each file family. Each keeps the
 * same cream spots, snout and dark eyes as the main application icon.
 * A distinct clasp on the smallest sizes also sets them apart in monochrome.
 */
const DYES = {
  yellow: { coat: "#f2b84b", shade: "#d99a26", ink: "#25436f", clasp: "M7 12H9V15H7Z" },
  indigo: {
    coat: "#3f659f",
    shade: "#25436f",
    ink: "#25436f",
    clasp: "M5 12H7V15H5ZM9 12H11V15H9Z",
  },
  gromwell: {
    coat: "#ab84f1",
    shade: "#8a5fd6",
    ink: "#5a33a3",
    clasp: "M3 12H5V15H3ZM7 12H9V15H7ZM11 12H13V15H11Z",
  },
  persimmon: { coat: "#e07a2c", shade: "#bc5c0a", ink: "#8a4205", clasp: "M5 12H11L8 15Z" },
  red: {
    coat: "#d2566a",
    shade: "#ad2f46",
    ink: "#8e1f36",
    clasp: "M2 12H5V15H2ZM11 12H14V15H11Z",
  },
  jade: { coat: "#2fae9a", shade: "#1a8475", ink: "#0f5f54", clasp: "M6 12H10V15H6Z" },
  mugwort: {
    coat: "#74c881",
    shade: "#51a860",
    ink: "#2d6e3a",
    clasp: "M2 12H7V15H2ZM9 12H14V15H9Z",
  },
  stone: {
    coat: "#97a0ae",
    shade: "#717c8d",
    ink: "#444e5e",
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

/** An archive with its extension on a paper label. */
export function badge(name) {
  const { coat, shade, ink } = dye(name);
  const box = { x: 32, y: 145, width: 192, height: 77, weight: name.length > 3 ? 13 : 17 };
  const letters = word(name.toUpperCase(), box);
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
  <rect x="16" y="66" width="224" height="180" rx="27" fill="#1d2433" opacity=".2"/>
  <rect x="16" y="57" width="224" height="184" rx="26" fill="${shade}"/>
  <path fill="#faf9f3" d="M20 121H236V210Q236 234 211 234H45Q20 234 20 210Z"/>
  <path fill="${coat}" d="M16 129V81Q16 55 42 55H214Q240 55 240 81V129Z"/>
  <path fill="${shade}" d="M22 55H234Q222 92 195 96L190 129H66L61 96Q34 92 22 55Z"/>
  <path fill="${coat}" stroke="${shade}" stroke-width="5" d="M62 98Q19 93 10 42Q7 20 31 20Q64 20 89 40L167 40Q192 20 225 20Q249 20 246 42Q237 93 194 98Z"/>
  <path fill="#fff3d8" d="M29 37Q59 36 78 57L61 78Q32 70 29 37ZM227 37Q197 36 178 57L195 78Q224 70 227 37Z"/>
  <path fill="${coat}" stroke="${shade}" stroke-width="5" d="M67 111Q54 102 62 80Q72 44 107 32L101 15L122 21L137 7L138 22L154 19L149 32Q184 44 194 80Q202 102 189 111Q163 131 128 130Q93 131 67 111Z"/>
  <g fill="#faf9f3">
    <ellipse cx="128" cy="43" rx="6" ry="9"/>
    <circle cx="111" cy="57" r="6"/><circle cx="145" cy="57" r="6"/>
    <path d="M62 87Q89 108 112 96Q128 84 144 96Q167 108 194 87C195 118 161 113 151 135H105C95 113 61 118 62 87Z"/>
  </g>
  <g fill="#222338">
    <ellipse cx="93" cy="84" rx="12" ry="16"/>
    <ellipse cx="163" cy="84" rx="12" ry="16"/>
    <path d="M111 109Q128 101 145 109Q148 121 128 126Q108 121 111 109Z"/>
  </g>
  <circle fill="#fff" cx="89" cy="79" r="4"/><circle fill="#fff" cx="159" cy="79" r="4"/>
  <path fill="none" stroke="${ink}" stroke-width="${box.weight}" stroke-linecap="round" stroke-linejoin="round" d="${letters}"/>
</svg>
`;
}

/** Below 28 pixels the coat and the clasp replace the extension. */
export function smallBadge(name) {
  const { coat, shade, ink, clasp } = dye(name);
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <rect fill="${shade}" x="1" y="5" width="14" height="10.5" rx="2"/>
  <path fill="${coat}" d="M.5 2Q2.5 .75 5.5 3L7 2L8.5 1L9 2L10.5 3Q13.5 .75 15.5 2Q16 5 13 6.5L14 10H2L3 6.5Q0 5 .5 2Z"/>
  <path fill="#fff3d8" d="M2 3Q4 3 4.5 4L3 5.5ZM14 3Q12 3 11.5 4L13 5.5ZM8 3Q10 5.5 8 5.5Q6 5.5 8 3ZM2 8Q5 10 8 8Q11 10 14 8Q14 10 10 12H6Q2 10 2 8Z"/>
  <g fill="#222338">
    <ellipse cx="5.5" cy="7" rx="1" ry="1.5"/><ellipse cx="10.5" cy="7" rx="1" ry="1.5"/>
    <path d="M6.5 9.5Q8 8.5 9.5 9.5Q9 11 8 11Q7 11 6.5 9.5Z"/>
  </g>
  <path fill="#fff" d="M2 12H14V14H2Z"/>
  <path fill="${ink}" d="${clasp}"/>
</svg>
`;
}
