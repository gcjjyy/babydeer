#!/usr/bin/env python3
"""Makes languages.rs from what Wikipedia offers for download.

usage: languages.py FOLDER > languages.rs && rustfmt --edition 2024 languages.rs

FOLDER contains from https://dumps.wikimedia.org/<language>wiki/latest/
- for every language the titles of its articles,
  <language>wiki-latest-all-titles-in-ns0.gz
- for Korean, Japanese and Chinese also some texts, because names of people and
  places alone give a wrong idea of them. The first 6 MB are enough of
  <language>wiki-latest-pages-articles-multistream1.xml-*.bz2
"""

import bz2
import collections
import glob
import gzip
import math
import os
import sys
import unicodedata

# Language, code pages from the most to the least likely one, how many bits less
# likely it is than the most common languages, and letters outside of ASCII unless
# it has a script of its own.
LANGUAGES = [
    ("ko", "cp949", 1, None),
    ("ja", "cp932 euc-jp", 1, None),
    ("zh", "cp936", 0, None),
    ("zh-hant", "cp950", 2, None),
    ("ru", "cp866 windows-1251 koi8-r", 0, None),
    ("uk", "cp866 windows-1251 koi8-u", 2, None),
    ("bg", "cp866 windows-1251 cp855", 3, None),
    ("sr", "cp855 windows-1251", 4, None),
    ("el", "cp737 windows-1253 cp869", 2, None),
    ("he", "cp862 windows-1255", 3, None),
    ("ar", "cp720 windows-1256", 3, None),
    ("fa", "windows-1256", 3, None),
    ("th", "windows-874", 2, None),
    ("vi", "windows-1258", 2, None),
    ("tr", "cp857 windows-1254", 1, "çğıöşüâîûİ"),
    ("pl", "cp852 windows-1250 iso-8859-2", 1, "ąćęłńóśźż"),
    ("cs", "cp852 windows-1250 iso-8859-2", 2, "áčďéěíňóřšťúůýž"),
    ("sk", "cp852 windows-1250 iso-8859-2", 4, "áäčďéíĺľňóôŕšťúýž"),
    ("hu", "cp852 windows-1250 iso-8859-2", 2, "áéíóöőúüű"),
    ("ro", "cp852 windows-1250 iso-8859-2", 3, "ăâîșțşţ"),
    ("hr", "cp852 windows-1250 iso-8859-2", 4, "čćđšž"),
    ("sl", "cp852 windows-1250 iso-8859-2", 5, "čšžćđ"),
    ("lt", "cp775 windows-1257", 5, "ąčęėįšųūž"),
    ("lv", "cp775 windows-1257", 6, "āčēģīķļņšūž"),
    ("et", "cp775 windows-1257", 6, "äöüõšž"),
    ("de", "cp850 windows-1252", 0, "äöüßéèà"),
    ("fr", "cp850 windows-1252", 0, "éèêëàâçôûùîïüœæ"),
    ("es", "cp850 windows-1252", 0, "áéíóúñü"),
    ("pt", "cp850 windows-1252 cp860", 1, "ãçéíáóêúôâõàü"),
    ("it", "cp850 windows-1252", 1, "àèéìòùî"),
    ("nl", "cp850 windows-1252", 3, "ëéïöüèê"),
    ("sv", "cp850 windows-1252", 2, "åäöéü"),
    ("da", "cp850 windows-1252", 3, "æøåéö"),
    ("no", "cp850 windows-1252", 3, "æøåéòô"),
    ("fi", "cp850 windows-1252", 3, "äöåéšž"),
    ("is", "cp850 windows-1252 cp861", 7, "ðíóáöúæéýþ"),
    # Names in several of these languages, as in a collection of music.
    ("en", "cp850 windows-1252", 1, "".join(map(chr, range(0xC0, 0x180)))),
]
WESTERN = [language for language, pages, *_ in LANGUAGES if pages.startswith("cp850")]
SCRIPTS = {
    "ko": ("가", "힣"),
    "ja": ("ぁ", "鿿"),
    "zh": ("一", "鿿"),
    "ru": ("а", "ґ"),
    "el": ("ΐ", "ώ"),
    "he": ("א", "ת"),
    "ar": ("ء", "ۓ"),
    "th": ("ก", "๎"),
}
FAMILY = {"zh-hant": "zh", "uk": "ru", "bg": "ru", "sr": "ru", "fa": "ar"}
# So many characters are listed; the rest is described by rules in detect.rs.
EAST_ASIAN = {"ko": 600, "ja": 1000, "zh": 1500, "zh-hant": 1500}
# windows-1258 stores the tone of a Vietnamese vowel as a character of its own.
TONES = "\u0300\u0301\u0303\u0309\u0323"
MAX_BITS = 13


def lines(folder, language, kind):
    """A few million characters, spread over the whole file."""
    (path,) = glob.glob(os.path.join(folder, f"{language}wiki-latest-{kind}"))
    if path.endswith(".gz"):
        step = max(1, os.path.getsize(path) // 1_500_000)
        with gzip.open(path, "rt", encoding="utf-8") as file:
            yield from (line for i, line in enumerate(file) if i % step == 0)
        return
    with open(path, "rb") as file:
        data = file.read(6_000_000)
    while data:
        stream = bz2.BZ2Decompressor()
        yield from stream.decompress(data).decode("utf-8", "ignore").split("\n")
        data = stream.unused_data


def small(letter):
    return letter.lower() if len(letter.lower()) == 1 else letter


def split_tone(letter):
    parts = unicodedata.normalize("NFD", letter)
    tones = "".join(c for c in parts if c in TONES)
    return unicodedata.normalize("NFC", "".join(c for c in parts if c not in TONES)) + tones


def alphabet(language, letters):
    if language == "vi":
        letters = "".join(chr(c) for c in range(0xC0, 0x1EFA) if c < 0x1B1 or c > 0x1E9F)
    if not letters:
        first, last = SCRIPTS[FAMILY.get(language, language)]
        letters = "".join(map(chr, range(ord(first), ord(last) + 1)))
    return {c for c in letters if c.isalpha() or unicodedata.combining(c)}


# Chinese articles are written in one of two ways; many titles look the same in both.
SIMPLIFIED, TRADITIONAL = (
    {c for c in alphabet("zh", None) if c.encode(e, "ignore")} for e in ("gb2312", "big5")
)


def is_chinese(line, language):
    simplified, traditional = (sum(c in s for c in line) for s in (SIMPLIFIED, TRADITIONAL))
    return simplified >= traditional if language == "zh" else traditional >= simplified


def count(language, letters, source):
    """Share of each character among all letters."""
    own = alphabet(language, letters)
    raw = collections.Counter()
    for line in source:
        if own.isdisjoint(line) and own.isdisjoint(line.lower()):
            continue
        if not FAMILY.get(language, language) == "zh" or is_chinese(line, language):
            raw.update(line)
    counts = collections.Counter()
    for c, n in raw.items():
        if c.isascii() and c.isalpha() and language not in EAST_ASIAN:
            counts["ascii"] += n
        if small(c) in own:
            counts[small(c)] += n
            if language == "vi":
                counts.update({p: n for p in split_tone(small(c)) if p != small(c) and not p.isascii()})
    total = sum(counts.values())
    del counts["ascii"]
    return {c: n / total for c, n in counts.items()}


def bands(language, letters, folder):
    """Characters by the number of bits that each of them carries."""
    family = FAMILY.get(language, language) if language in EAST_ASIAN else language
    sources = WESTERN[:-1] if language == "en" else [family]
    titles = [count(language, letters, lines(folder, source, "all-titles-in-ns0.gz")) for source in sources]
    shares = {c: sum(t.get(c, 0) for t in titles) / len(titles) for c in set().union(*titles)}
    if language in EAST_ASIAN:
        texts = count(language, letters, lines(folder, family, "pages-articles-multistream1.xml-*.bz2"))
        shares = {c: (shares.get(c, 0) + texts.get(c, 0)) / 2 for c in shares | texts}
    # Romanian has got two more letters since Unicode exists; before, they were
    # written with a cedilla, which looks almost the same.
    for new, old in zip("șț", "şţ"):
        if new in shares:
            shares[new] = shares[old] = shares.get(new, 0) + shares.get(old, 0)
    result = collections.defaultdict(str)
    top = sorted(shares, key=lambda c: (-shares[c], c))[: EAST_ASIAN.get(language, 200)]
    for c in top:
        bits = max(3, round(-math.log2(shares[c])))
        if bits <= MAX_BITS:
            result[bits] += c
    return sorted(result.items())


def literal(text):
    """A string, over several lines if necessary, with combining characters escaped."""
    show = lambda c: f"\\u{{{ord(c):x}}}" if unicodedata.combining(c) or unicodedata.category(c) == "Mn" else c
    pieces = [text[i : i + 40] for i in range(0, len(text), 40)]
    return '"' + "\\\n    ".join("".join(map(show, piece)) for piece in pieces) + '"'


print("""//! How often characters occur in the languages of the world, and in which code pages
//! names used to be stored where these are spoken.
//!
//! Made by `languages.py` from titles and texts of Wikipedia articles.

pub(super) struct Language {
    /// As in a locale; `zh-hant` is Chinese in traditional characters.
    pub code: &'static str,
    /// The most likely one comes first: that of DOS, which Windows uses for ZIP.
    pub pages: &'static [&'static str],
    /// How many bits less likely names in this language are than in the most common ones.
    pub rarity: i32,
    /// Characters, all in lower case, by the number of bits that each of them carries.
    /// 4 bits mean that it makes up 1/16 of all letters, 10 bits that it is one in a
    /// thousand.
    pub letters: &'static [(i32, &'static str)],
}

pub(super) const LANGUAGES: &[Language] = &[""")
for code, pages, rarity, letters in LANGUAGES:
    print(f'    Language {{\n        code: "{code}",')
    print("        pages: &[" + ", ".join(f'"{p}"' for p in pages.split()) + f"],\n        rarity: {rarity},")
    print("        letters: &[")
    for bits, text in bands(code, letters, sys.argv[1]):
        print(f"            ({bits}, {literal(text)}),")
    print("        ],\n    },")
    print(code, file=sys.stderr)
print("];")
