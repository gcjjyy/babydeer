//! Texts, numbers, sizes and dates in the language of the user.
//!
//! The texts are in `locales/<language>/<namespace>.json` at the root of the
//! repository, where the desktop app takes them from as well. A key is
//! `<namespace>.<key in the file>`. A text is a string with `{name}`
//! placeholders, or an object with one such string for every plural category of
//! the placeholder `count`:
//!
//! ```json
//! { "files": { "one": "{count} file", "other": "{count} files" } }
//! ```

use std::{
    collections::HashMap,
    env, fmt,
    path::Path,
    sync::{Mutex, PoisonError},
};

use babydeer_core::ErrorCode;
use jiff::{Timestamp, tz::TimeZone};
use serde::Deserialize;

type Source = (&'static str, &'static [(&'static str, &'static str)]);

/// Language → namespace → JSON.
static SOURCES: &[Source] = include!(concat!(env!("OUT_DIR"), "/texts.rs"));

/// A language and its conventions.
#[derive(Debug, PartialEq, Eq)]
pub struct Language {
    /// For example `ko` or `pt-BR`.
    pub code: &'static str,
    /// What the language calls itself.
    pub name: &'static str,
    plural: Plural,
    decimal: char,
    group: char,
    /// Digits in front of the first separator that make one worthwhile.
    group_from: usize,
    date: &'static str,
}

/// Families of plural rules, for whole numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plural {
    /// 한국어, 日本語...: no distinction.
    None,
    /// One, and everything else.
    One,
    /// Zero counts as singular.
    ZeroOne,
    /// Russian and Ukrainian: 1, 21, 31 / 2-4, 22-24 / the rest.
    EastSlavic,
    /// Polish: 1 / 2-4, 22-24 / the rest.
    Polish,
}

const NARROW_SPACE: char = '\u{202f}';
const NO_BREAK_SPACE: char = '\u{a0}';

const fn language(
    code: &'static str,
    name: &'static str,
    plural: Plural,
    (group, decimal): (char, char),
    date: &'static str,
) -> Language {
    Language {
        code,
        name,
        plural,
        decimal,
        group,
        group_from: 1,
        date,
    }
}

/// Languages Baby Deer can be translated to. Dates are in the usual order but
/// always with two digits for day and month, so that columns stay straight.
static LANGUAGES: [Language; 16] = [
    language("en", "English", Plural::One, (',', '.'), "%Y-%m-%d"),
    language("ko", "한국어", Plural::None, (',', '.'), "%Y-%m-%d"),
    language("ja", "日本語", Plural::None, (',', '.'), "%Y/%m/%d"),
    language("zh-CN", "简体中文", Plural::None, (',', '.'), "%Y/%m/%d"),
    language("zh-TW", "繁體中文", Plural::None, (',', '.'), "%Y/%m/%d"),
    language("de", "Deutsch", Plural::One, ('.', ','), "%d.%m.%Y"),
    language(
        "fr",
        "Français",
        Plural::ZeroOne,
        (NARROW_SPACE, ','),
        "%d/%m/%Y",
    ),
    Language {
        group_from: 2,
        ..language("es", "Español", Plural::One, ('.', ','), "%d/%m/%Y")
    },
    language("it", "Italiano", Plural::One, ('.', ','), "%d/%m/%Y"),
    language(
        "pt-BR",
        "Português (Brasil)",
        Plural::ZeroOne,
        ('.', ','),
        "%d/%m/%Y",
    ),
    language(
        "ru",
        "Русский",
        Plural::EastSlavic,
        (NO_BREAK_SPACE, ','),
        "%d.%m.%Y",
    ),
    language(
        "uk",
        "Українська",
        Plural::EastSlavic,
        (NO_BREAK_SPACE, ','),
        "%d.%m.%Y",
    ),
    Language {
        group_from: 2,
        ..language(
            "pl",
            "Polski",
            Plural::Polish,
            (NO_BREAK_SPACE, ','),
            "%d.%m.%Y",
        )
    },
    language("tr", "Türkçe", Plural::One, ('.', ','), "%d.%m.%Y"),
    language("vi", "Tiếng Việt", Plural::None, ('.', ','), "%d/%m/%Y"),
    language(
        "id",
        "Bahasa Indonesia",
        Plural::None,
        ('.', ','),
        "%d/%m/%Y",
    ),
];

/// Plural categories as Unicode names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Category {
    One,
    Few,
    Many,
    Other,
}

impl Plural {
    fn category(self, n: u64) -> Category {
        let few = matches!(n % 10, 2..=4) && !matches!(n % 100, 12..=14);
        match self {
            Plural::One if n == 1 => Category::One,
            Plural::ZeroOne if n <= 1 => Category::One,
            Plural::EastSlavic if n % 10 == 1 && n % 100 != 11 => Category::One,
            Plural::Polish if n == 1 => Category::One,
            Plural::EastSlavic | Plural::Polish if few => Category::Few,
            Plural::EastSlavic | Plural::Polish => Category::Many,
            _ => Category::Other,
        }
    }
}

/// Languages there are texts for, English first.
pub fn available() -> impl Iterator<Item = &'static Language> {
    LANGUAGES
        .iter()
        .filter(|l| SOURCES.iter().any(|(code, _)| *code == l.code))
}

/// The language to use: the one chosen in the settings, or the best match for
/// the languages the user reads, or English.
pub fn choose(setting: Option<&str>, preferred: &[String]) -> &'static Language {
    setting
        .into_iter()
        .chain(preferred.iter().map(String::as_str))
        .find_map(matching)
        .unwrap_or(&LANGUAGES[0])
}

/// The available language closest to a tag such as `pt-PT` or `zh_HK.UTF-8`.
///
/// Another region is no problem, another script is: who reads traditional
/// Chinese should rather get English than simplified Chinese.
fn matching(tag: &str) -> Option<&'static Language> {
    let tag = tag
        .split(['.', '@'])
        .next()?
        .replace('_', "-")
        .to_lowercase();
    let mut parts = tag.split('-');
    let language = match parts.next()? {
        "in" => "id",
        other => other,
    };
    let wanted = if language == "zh" {
        let traditional = parts.any(|p| matches!(p, "hant" | "tw" | "hk" | "mo"));
        if traditional { "zh-TW" } else { "zh-CN" }
    } else {
        language
    };
    available().find(|l| l.code == wanted || l.code.split('-').next() == Some(wanted))
}

/// Languages the user prefers according to the system, best first.
pub fn system_locales() -> Vec<String> {
    let variable = |name: &str| env::var(name).ok().filter(|v| !v.is_empty());
    // Scripts set this to get output that does not depend on the user.
    if variable("LC_ALL").is_some_and(|v| is_neutral(&v)) {
        return Vec::new();
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        sys_locale::get_locales().collect()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let Some(locale) = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(variable)
        else {
            return Vec::new();
        };
        if is_neutral(&locale) {
            return Vec::new();
        }
        // A list like "ko:en" by which GNU programs choose their messages.
        let list = variable("LANGUAGE").unwrap_or_default();
        list.split(':')
            .chain([locale.as_str()])
            .filter_map(|tag| tag.split(['.', '@']).next())
            .filter(|tag| !tag.is_empty())
            .map(|tag| tag.replace('_', "-"))
            .collect()
    }
}

/// The language whose old encodings are likely in files from before Unicode.
/// English says nothing about that, so the next one counts.
pub fn legacy_locale(setting: Option<&str>, preferred: &[String]) -> Option<String> {
    let languages = setting
        .into_iter()
        .chain(preferred.iter().map(String::as_str));
    let mut others = languages.filter(|l| !l.to_ascii_lowercase().starts_with("en"));
    others.next().map(str::to_owned)
}

fn is_neutral(locale: &str) -> bool {
    matches!(locale.split('.').next(), Some("C" | "POSIX"))
}

/// A text as it is in the file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
enum Message {
    Plain(String),
    Plural(HashMap<Category, String>),
}

type Messages = HashMap<String, Message>;

/// All texts of a language. Parsed once and kept.
fn messages(code: &str) -> &'static Messages {
    static LOADED: Mutex<Vec<(&'static str, &'static Messages)>> = Mutex::new(Vec::new());
    static NOTHING: std::sync::LazyLock<Messages> = std::sync::LazyLock::new(Messages::new);
    let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, found)) = loaded.iter().find(|(language, _)| *language == code) {
        return found;
    }
    let Some((language, files)) = SOURCES.iter().find(|(language, _)| *language == code) else {
        return &NOTHING;
    };
    let mut all = Messages::new();
    for (namespace, json) in *files {
        // The build script has read these files, and a test checks their form.
        let part: Messages = serde_json::from_str(json).unwrap_or_default();
        all.extend(
            part.into_iter()
                .map(|(key, m)| (format!("{namespace}.{key}"), m)),
        );
    }
    let all: &'static Messages = Box::leak(Box::new(all));
    loaded.push((language, all));
    all
}

/// The value of a placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arg {
    Text(String),
    /// Written with the separators of the language.
    Number(u64),
}

impl From<&str> for Arg {
    fn from(text: &str) -> Self {
        Arg::Text(text.to_owned())
    }
}

impl From<String> for Arg {
    fn from(text: String) -> Self {
        Arg::Text(text)
    }
}

impl From<&String> for Arg {
    fn from(text: &String) -> Self {
        Arg::Text(text.clone())
    }
}

impl From<&Path> for Arg {
    fn from(path: &Path) -> Self {
        Arg::Text(path.display().to_string())
    }
}

impl From<u64> for Arg {
    fn from(number: u64) -> Self {
        Arg::Number(number)
    }
}

impl From<usize> for Arg {
    fn from(number: usize) -> Self {
        Arg::Number(number as u64)
    }
}

/// Fill in a text: `text!(texts, "cli.extracted", count = 3, folder = name)`.
#[macro_export]
macro_rules! text {
    ($texts:expr, $key:expr $(, $name:ident = $value:expr)* $(,)?) => {
        $texts.text($key, &[$((stringify!($name), $crate::i18n::Arg::from($value))),*])
    };
}

/// The texts of one language, with English for what is missing.
#[derive(Clone, Copy)]
pub struct Texts {
    language: &'static Language,
    own: &'static Messages,
    english: &'static Messages,
}

impl fmt::Debug for Texts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Texts({})", self.language.code)
    }
}

const UNITS: [&str; 6] = [
    "units.bytes",
    "units.kilobytes",
    "units.megabytes",
    "units.gigabytes",
    "units.terabytes",
    "units.petabytes",
];

impl Texts {
    pub fn new(language: &'static Language) -> Self {
        Texts {
            language,
            own: messages(language.code),
            english: messages("en"),
        }
    }

    pub fn english() -> Self {
        Self::new(&LANGUAGES[0])
    }

    pub fn language(&self) -> &'static Language {
        self.language
    }

    pub fn has(&self, key: &str) -> bool {
        self.own.contains_key(key) || self.english.contains_key(key)
    }

    /// The codes warnings can have, which all have a text.
    pub fn warning_codes() -> Vec<&'static str> {
        let keys = messages("en").keys();
        let codes = keys.filter_map(|key| key.strip_prefix("errors."));
        let is_error = |code: &str| ErrorCode::ALL.iter().any(|e| e.as_str() == code);
        let mut codes: Vec<_> = codes
            .filter(|code| !code.ends_with("_hint") && !is_error(code))
            .collect();
        codes.sort_unstable();
        codes
    }

    /// The text for `key` with its placeholders filled in. A missing text
    /// appears as its key.
    pub fn text(&self, key: &str, args: &[(&str, Arg)]) -> String {
        let (message, plural) = match (self.own.get(key), self.english.get(key)) {
            (Some(own), _) => (own, self.language.plural),
            (None, Some(english)) => (english, Plural::One),
            (None, None) => return key.to_owned(),
        };
        let template = match message {
            Message::Plain(text) => text,
            Message::Plural(forms) => {
                let count = args.iter().find_map(|(name, value)| match value {
                    Arg::Number(n) if *name == "count" => Some(*n),
                    _ => None,
                });
                let category = count.map_or(Category::Other, |n| plural.category(n));
                let form = forms
                    .get(&category)
                    .or_else(|| forms.get(&Category::Other))
                    .or_else(|| forms.values().next());
                match form {
                    Some(text) => text,
                    None => return key.to_owned(),
                }
            }
        };
        self.fill(template, args)
    }

    fn fill(&self, template: &str, args: &[(&str, Arg)]) -> String {
        let mut out = String::with_capacity(template.len() + 32);
        let mut rest = template;
        while let Some((before, after)) = rest.split_once('{') {
            out.push_str(before);
            let value = after.split_once('}').and_then(|(name, tail)| {
                let (_, value) = args.iter().find(|(n, _)| *n == name)?;
                Some((value, tail))
            });
            match value {
                Some((value, tail)) => {
                    match value {
                        Arg::Text(text) => out.push_str(text),
                        Arg::Number(n) => out.push_str(&self.number(*n)),
                    }
                    rest = tail;
                }
                None => {
                    out.push('{');
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// `1,234,567`
    pub fn number(&self, n: u64) -> String {
        let digits = n.to_string();
        let first = digits.len().saturating_sub(1) % 3 + 1;
        if digits.len() < 3 + self.language.group_from {
            return digits;
        }
        let mut out = String::with_capacity(digits.len() * 2);
        for (i, digit) in digits.chars().enumerate() {
            if i >= first && (i - first).is_multiple_of(3) {
                out.push(self.language.group);
            }
            out.push(digit);
        }
        out
    }

    /// At most three significant digits: `1.24`, `12.4`, `124`, `0.98`.
    fn short_decimal(&self, value: f64) -> String {
        let decimals = match value {
            v if v >= 99.95 => 0,
            v if v >= 9.995 => 1,
            v if v >= 0.9995 => 2,
            _ => 3,
        };
        let text = format!("{value:.decimals$}");
        let text = if decimals == 0 {
            text.as_str()
        } else {
            text.trim_end_matches('0').trim_end_matches('.')
        };
        text.replace('.', self.language.decimal.encode_utf8(&mut [0; 4]))
    }

    /// `1.24 GB`: three significant digits, units are powers of 1024.
    ///
    /// What would need four digits moves on to the next unit, so that columns
    /// stay narrow: 1010 KB becomes 0.986 MB.
    pub fn size(&self, bytes: u64) -> String {
        if bytes < 1024 {
            return text!(self, "units.bytes", value = bytes);
        }
        let mut value = bytes as f64 / 1024.0;
        let mut unit = 1;
        while value >= 999.5 && unit + 1 < UNITS.len() {
            value /= 1024.0;
            unit += 1;
        }
        text!(self, UNITS[unit], value = self.short_decimal(value))
    }

    pub fn speed(&self, bytes_per_second: u64) -> String {
        text!(self, "units.perSecond", size = self.size(bytes_per_second))
    }

    /// Date and time in the time zone of the computer, always 16 columns wide.
    pub fn date_time(&self, time: Timestamp) -> String {
        self.date_time_in(time, &TimeZone::system())
    }

    fn date_time_in(&self, time: Timestamp, zone: &TimeZone) -> String {
        let local = time.to_zoned_datetime(zone.clone());
        let format = format!("{} %H:%M", self.language.date);
        jiff::fmt::strtime::format(format, &local).unwrap_or_else(|_| time.to_string())
    }

    /// How long something took: "8 seconds", "3 minutes".
    pub fn duration(&self, seconds: f64) -> String {
        let seconds = (seconds.round().max(1.0)) as u64;
        if seconds < 60 {
            return text!(self, "units.seconds", count = seconds);
        }
        let minutes = (seconds + 30) / 60;
        if minutes < 60 {
            return text!(self, "units.minutes", count = minutes);
        }
        match (minutes / 60, minutes % 60) {
            (hours, 0) => text!(self, "units.fullHours", count = hours),
            (hours, minutes) => {
                text!(self, "units.hours", count = hours, minutes = minutes)
            }
        }
    }

    /// What an error code means, for people.
    pub fn error(&self, code: &str) -> String {
        text!(self, &format!("errors.{code}"))
    }

    /// What to do about it.
    pub fn hint(&self, code: &str) -> String {
        text!(self, &format!("errors.{code}_hint"))
    }
}
