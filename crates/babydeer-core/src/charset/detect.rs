//! Finding out in which code page names are stored.
//!
//! The right code page turns the bytes into words of some language. How well a text
//! fits a language is measured like in data compression, by the number of bits it
//! takes to write it down: a letter that makes up 1/16 of all letters takes 4 bits,
//! one in a thousand takes 10, and a character that has no place in the language
//! takes a lot. The combination of code page and language that takes the least wins.
//!
//! The bits of all names add up. What is known beforehand, above all the user's
//! locale, counts as much as a letter or two, so it decides only if there is hardly
//! anything to go by.

use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

use unicode_normalization::UnicodeNormalization;

use super::{
    CodePage,
    languages::{LANGUAGES, Language},
};

/// Bytes to look at. Ten names are nearly always enough.
const SAMPLE_LEN: usize = 2 << 10;

/// Not a letter less, because it may be the second half of an East Asian character.
const ASCII: i32 = 5;
/// The next word is written in another script, as in "GPS데이터".
const NEXT_TO_EAST_ASIAN: i32 = 3;
/// Letters of two scripts in one word, which does not happen in real names.
const MIXED_SCRIPTS: i32 = 12;
/// "aB". Two capitals are more likely than that.
const CAPITAL_IN_A_WORD: i32 = 8;
/// "M³hlen", which is what becomes of "Mühlen".
const SIGN_IN_A_WORD: i32 = 8;
/// A letter that belongs to another Western language, as in the names of people.
const FOREIGN: i32 = 3;
/// Other text rarely happens to be valid UTF-8.
const UNICODE_BY_CHANCE: i32 = 6;
/// It happens more often than that somebody mixes UTF-8 with something else.
const MIXED: i32 = UNICODE_BY_CHANCE + 10;

/// All languages whose letters are in no code page. Names in them can only be UTF-8.
const UNICODE_ONLY: Language = Language {
    code: "",
    pages: &[],
    rarity: 12,
    letters: &[],
};

static MODELS: LazyLock<Vec<Model>> = LazyLock::new(|| {
    let languages = LANGUAGES.iter().chain([&UNICODE_ONLY]);
    languages.map(Model::new).collect()
});

/// How the names of an archive are stored.
pub(super) struct Guess {
    pub page: CodePage,
    /// Names that are valid UTF-8 are just that, the code page is for the others.
    pub is_mixed: bool,
}

pub(super) fn detect<'a>(names: impl IntoIterator<Item = &'a [u8]>, locale: &str) -> Guess {
    let (mut valid, mut invalid) = (Sample::default(), Sample::default());
    for name in names.into_iter().filter(|name| !name.is_ascii()) {
        match std::str::from_utf8(name) {
            Ok(_) => valid.add(name),
            Err(_) => invalid.add(name),
        }
    }
    if invalid.text.is_empty() {
        return Guess {
            page: best_page(&valid.text, locale, |_| true).0,
            is_mixed: false,
        };
    }
    // This may still be UTF-8, with a name that has been cut off somewhere.
    let (page, _) = best_page(&invalid.text, locale, |_| true);
    let bits_as = |page| best_page(&valid.text, locale, |candidate| candidate == page).1;
    Guess {
        page,
        is_mixed: page != CodePage::UTF_8 && bits_as(CodePage::UTF_8) + MIXED < bits_as(page),
    }
}

/// Names of files and folders, each of them once.
#[derive(Default)]
struct Sample<'a> {
    text: Vec<u8>,
    seen: HashSet<&'a [u8]>,
}

impl<'a> Sample<'a> {
    fn add(&mut self, path: &'a [u8]) {
        // No code page has a slash as a part of another character.
        for name in path.split(|&byte| byte == b'/') {
            let has_room = self.text.is_empty() || self.text.len() + name.len() < SAMPLE_LEN;
            if has_room && !name.is_ascii() && self.seen.insert(name) {
                self.text.extend(name.iter().take(SAMPLE_LEN));
                self.text.push(b'\n');
            }
        }
    }
}

/// The code page that turns the names into words, and the bits it takes then. It is
/// UTF-8 if there are no names.
fn best_page(
    sample: &[u8],
    locale: &str,
    is_candidate: impl Fn(CodePage) -> bool,
) -> (CodePage, i32) {
    if sample.is_empty() {
        return (CodePage::UTF_8, 0);
    }
    let mut best = (CodePage::UTF_8, i32::MAX);
    let mut texts: HashMap<&str, Text> = HashMap::new();
    // The user's language comes first, because the others are given up as soon as
    // they are worse than the best one so far.
    let (native, foreign): (Vec<_>, Vec<_>) = MODELS
        .iter()
        .partition(|model| model.language.code == locale);
    for model in native.iter().chain(&foreign) {
        let pages = model.language.pages.iter().chain(&["utf-8"]);
        for (order, &label) in pages.enumerate() {
            let Some(page) = CodePage::for_label(label).filter(|&page| is_candidate(page)) else {
                continue;
            };
            let text = texts
                .entry(label)
                .or_insert_with(|| Text::new(sample, page));
            let order = match order {
                _ if page == CodePage::UTF_8 => -UNICODE_BY_CHANCE,
                0 => 0,
                1 => 1,
                _ => 5,
            };
            let is_native = model.language.code == locale;
            // A single CP949 syllable or GBK ideograph can also be two common
            // letters of a different alphabet. There is no second word to help us.
            // A GB2312 pair may even be valid UTF-8 for one accented Latin
            // letter (猫 and è). A UTF-8 CJK character needs at least three bytes.
            if is_native
                && order == 0
                && matches!(sample, [_, _, b'\n'] | [_, _, b'.', ..])
                && (std::str::from_utf8(sample).is_err()
                    || (locale == "zh" && sample.iter().filter(|b| !b.is_ascii()).count() == 2))
                && matches!(
                    (locale, text.characters.as_slice()),
                    ("ko", [(_, Some(Script::Hangul))])
                        | ("zh" | "zh-hant", [(_, Some(Script::Han))])
                )
            {
                return (page, model.bits(text, 0, i32::MAX));
            }
            let language = if is_native { -7 } else { model.language.rarity };
            let bits = model.bits(text, order + language, best.1);
            if bits < best.1 {
                best = (page, bits);
            }
        }
    }
    best
}

/// The sample as it reads in one of the code pages.
struct Text {
    /// Everything but ASCII, in lower case.
    characters: Vec<(char, Option<Script>)>,
    /// The part of the bits that does not depend on the language.
    bits: i32,
}

impl Text {
    fn new(sample: &[u8], page: CodePage) -> Text {
        let mut text = page.decode(sample);
        if page == CodePage::UTF_8 {
            // Some systems store letters and their accents separately.
            text = text.nfc().collect();
        }
        let mut characters = Vec::new();
        let mut bits = 0;
        let mut before = None;
        let mut before_sign: Option<Script> = None;
        for c in text.chars() {
            let small = in_lower_case(c);
            let script = Script::of(small);
            if c.is_ascii() {
                bits += ASCII;
            } else {
                characters.push((small, script));
            }
            if let (Some((last, last_script)), Some(script)) = (before, script) {
                if script != last_script {
                    let east_asian = script.is_east_asian() || last_script.is_east_asian();
                    bits += if east_asian {
                        NEXT_TO_EAST_ASIAN
                    } else {
                        MIXED_SCRIPTS
                    };
                } else if c != small && char::is_lowercase(last) {
                    bits += CAPITAL_IN_A_WORD;
                }
            }
            if let (Some(before), Some(script)) = (before_sign, script)
                && !before.is_east_asian()
                && !script.is_east_asian()
            {
                bits += SIGN_IN_A_WORD;
            }
            let is_sign = !c.is_ascii() && script.is_none() && !"’‘´·–—".contains(c);
            before_sign = before.filter(|_| is_sign).map(|(_, script)| script);
            before = script.map(|script| (c, script));
        }
        Text { characters, bits }
    }
}

/// What a character is made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Script {
    Latin,
    Greek,
    Cyrillic,
    Hebrew,
    Arabic,
    Thai,
    Hangul,
    Kana,
    Han,
    /// Those that no code page has: of India and South-East Asia, Georgian and more.
    UnicodeOnly,
    /// Everything else, and letters of the above that no code page has.
    Other,
}

impl Script {
    /// `None` for anything but letters.
    fn of(c: char) -> Option<Script> {
        Some(match c {
            'a'..='z' | 'A'..='Z' => Script::Latin,
            '\0'..='\u{bf}' | '×' | '÷' | '\u{374}'..='\u{385}' | '\u{387}' => return None,
            '\u{c0}'..='\u{17f}' | 'Ơ' | 'ơ' | 'Ư' | 'ư' | 'Ș'..='ț' => Script::Latin,
            '\u{300}'..='\u{36f}' | '\u{1ea0}'..='\u{1ef9}' => Script::Latin,
            '\u{386}'..='\u{3ce}' => Script::Greek,
            '\u{400}'..='\u{45f}' | 'Ґ' | 'ґ' => Script::Cyrillic,
            '\u{5d0}'..='\u{5ea}' => Script::Hebrew,
            '\u{621}'..='\u{652}' | '\u{66e}'..='\u{6d3}' => Script::Arabic,
            '\u{e01}'..='\u{e4e}' if c != '฿' => Script::Thai,
            '\u{3131}'..='\u{318e}' | '\u{ac00}'..='\u{d7a3}' => Script::Hangul,
            '\u{3041}'..='\u{30fe}' | '\u{ff66}'..='\u{ff9f}' if c != '・' => Script::Kana,
            '々' | '〇' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' => Script::Han,
            '\u{530}'..='\u{58f}' | '\u{700}'..='\u{dff}' => Script::UnicodeOnly,
            '\u{e80}'..='\u{10ff}' | '\u{1200}'..='\u{1cff}' => Script::UnicodeOnly,
            _ if c.is_alphabetic() => Script::Other,
            _ => return None,
        })
    }

    fn is_east_asian(self) -> bool {
        matches!(self, Script::Hangul | Script::Kana | Script::Han)
    }
}

struct Model {
    language: &'static Language,
    letters: HashMap<char, i32>,
    scripts: HashSet<Script>,
}

impl Model {
    fn new(language: &'static Language) -> Self {
        let mut letters = table(language);
        let scripts: HashSet<Script> = letters.keys().filter_map(|&c| Script::of(c)).collect();
        if scripts.contains(&Script::Latin) {
            // English stands for the letters of all Western languages.
            let western = LANGUAGES.iter().find(|language| language.code == "en");
            for (letter, bits) in western.map(table).unwrap_or_default() {
                letters.entry(letter).or_insert(bits + FOREIGN);
            }
        }
        Model {
            language,
            letters,
            scripts,
        }
    }

    /// How much information a text has got if it is in this language, or `limit` if
    /// that is less.
    fn bits(&self, text: &Text, start: i32, limit: i32) -> i32 {
        let mut sum = start + text.bits;
        for &(c, script) in &text.characters {
            if sum >= limit {
                return limit;
            }
            sum += match self.letters.get(&c) {
                Some(bits) => *bits,
                None => self.bits_of_rare(c, script),
            };
        }
        sum
    }

    /// The bits of characters that are not in the table follow from how often such
    /// characters occur at all, and how many of them there are.
    fn bits_of_rare(&self, c: char, script: Option<Script>) -> i32 {
        let east_asian = self.scripts.iter().any(|s| s.is_east_asian());
        match (self.language.code, c) {
            // Laughing, crying and short answers in Korean. An encyclopedia has none of it.
            ("ko", 'ㅋ' | 'ㅎ' | 'ㅠ' | 'ㅜ' | 'ㅇ') => return 9,
            ("ko", 'ㄱ'..='ㅣ') => return 12,
            // Katakana of half the width, which old programs preferred.
            ("ja", '\u{ff66}'..='\u{ff9f}') => return 8,
            _ => {}
        }
        match script {
            Some(Script::UnicodeOnly) if self.language.pages.is_empty() => 7,
            Some(script) if !self.scripts.contains(&script) => 20,
            Some(_) if !east_asian => 14,
            Some(_) if self.is_taught_at_school(c) => 16,
            Some(_) => 24,
            None => match c {
                // Not a character at all.
                '\u{80}'..='\u{9f}' | '\u{e000}'..='\u{f8ff}' | '\u{fffd}' => 30,
                _ if east_asian => 13,
                // Quotation marks, dashes, °, © and the like.
                '\u{a0}'..='\u{bf}' | '\u{2010}'..='\u{203a}' | '€' | '№' | '™' => 14,
                _ => 22,
            },
        }
    }

    /// The East Asian standards begin with the characters for everyday use.
    fn is_taught_at_school(&self, c: char) -> bool {
        let page = self.language.pages.first();
        let bytes = page
            .and_then(|label| CodePage::for_label(label))
            .and_then(|page| page.encode(c.encode_utf8(&mut [0; 4])));
        let Some(&[lead, trail]) = bytes.as_deref() else {
            return false;
        };
        match self.language.code {
            // The 2350 syllables of KS X 1001.
            "ko" => (0xb0..=0xc8).contains(&lead) && trail >= 0xa1,
            // GB 2312, level 1.
            "zh" => (0xb0..=0xd7).contains(&lead) && trail >= 0xa1,
            // Big5, level 1.
            "zh-hant" => (0xa4..=0xc6).contains(&lead),
            // JIS X 0208, level 1.
            _ => (0x88..=0x97).contains(&lead),
        }
    }
}

fn table(language: &Language) -> HashMap<char, i32> {
    let bands = language.letters.iter();
    bands
        .flat_map(|(bits, letters)| letters.chars().map(|c| (c, *bits)))
        .collect()
}

fn in_lower_case(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let mut small = c.to_lowercase();
    // The Turkish dotted I turns into two characters.
    match (small.next(), small.next()) {
        (Some(small), None) => small,
        _ => c,
    }
}
