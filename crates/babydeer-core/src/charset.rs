//! Decoding file names that are not marked as Unicode.
//!
//! Old archives store names in whatever code page the creating computer used,
//! without saying which. We look at all names of an archive together, compare them
//! with what the languages of the world look like, and let the user override it.

use std::fmt;

use encoding_rs::Encoding;

use crate::FULL;

mod detect;
mod languages;
mod oem_tables;

/// A character encoding that file names may be stored in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CodePage(Kind);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Web(&'static Encoding),
    /// Index into `oem_tables::TABLES`.
    Oem(usize),
}

/// (label, canonical label): spellings that `encoding_rs` does not know.
const ALIASES: &[(&str, &str)] = &[
    ("cp949", "euc-kr"),
    ("949", "euc-kr"),
    ("ms949", "euc-kr"),
    ("uhc", "euc-kr"),
    ("cp932", "shift_jis"),
    ("932", "shift_jis"),
    ("cp936", "gbk"),
    ("936", "gbk"),
    ("cp950", "big5"),
    ("950", "big5"),
    ("cp866", "ibm866"),
    ("cp65001", "utf-8"),
    ("utf8", "utf-8"),
    ("cp10000", "macintosh"),
];

/// Encodings offered to users, most useful first.
const SELECTABLE: &[&str] = &[
    "utf-8",
    "cp949",
    "cp932",
    "cp936",
    "gb18030",
    "cp950",
    "euc-jp",
    "cp437",
    "cp850",
    "cp852",
    "cp855",
    "cp857",
    "cp858",
    "cp860",
    "cp861",
    "cp862",
    "cp863",
    "cp864",
    "cp865",
    "cp866",
    "cp869",
    "cp720",
    "cp737",
    "cp775",
    "iso-8859-2",
    "windows-874",
    "windows-1250",
    "windows-1251",
    "windows-1252",
    "windows-1253",
    "windows-1254",
    "windows-1255",
    "windows-1256",
    "windows-1257",
    "windows-1258",
    "koi8-r",
    "koi8-u",
    "macintosh",
];

impl CodePage {
    pub const UTF_8: CodePage = CodePage(Kind::Web(encoding_rs::UTF_8));
    pub const KOREAN: CodePage = CodePage(Kind::Web(encoding_rs::EUC_KR));
    pub const JAPANESE: CodePage = CodePage(Kind::Web(encoding_rs::SHIFT_JIS));
    pub const CHINESE_SIMPLIFIED: CodePage = CodePage(Kind::Web(encoding_rs::GBK));
    pub const CHINESE_TRADITIONAL: CodePage = CodePage(Kind::Web(encoding_rs::BIG5));
    pub const WESTERN: CodePage = CodePage(Kind::Web(encoding_rs::WINDOWS_1252));
    /// The original IBM PC character set, the default of the ZIP format.
    pub const DOS: CodePage = CodePage(Kind::Oem(0));

    /// Look up a code page by name or number: `cp949`, `949`, `euc-kr`,
    /// `Shift_JIS`, `cp437`, `utf-8`...
    pub fn for_label(label: &str) -> Option<CodePage> {
        let label = label.trim().to_ascii_lowercase();
        let digits = label
            .strip_prefix("cp")
            .or_else(|| label.strip_prefix("ibm"))
            .unwrap_or(&label);
        if let Ok(number) = digits.parse::<u16>()
            && let Some(index) = oem_tables::TABLES.iter().position(|t| t.0 == number)
        {
            return Some(CodePage(Kind::Oem(index)));
        }
        let canonical = ALIASES
            .iter()
            .find(|(alias, _)| *alias == label)
            .map_or(label.as_str(), |(_, name)| name);
        Encoding::for_label_no_replacement(canonical.as_bytes()).map(|e| CodePage(Kind::Web(e)))
    }

    /// Code page for a Windows code page number.
    pub fn for_number(number: u32) -> Option<CodePage> {
        match number {
            65001 => Some(CodePage::UTF_8),
            1200 => Some(CodePage(Kind::Web(encoding_rs::UTF_16LE))),
            1250..=1258 | 874 => CodePage::for_label(&format!("windows-{number}")),
            _ => CodePage::for_label(&number.to_string()),
        }
    }

    /// Labels a user may choose from, all accepted by [`CodePage::for_label`].
    pub fn selectable() -> &'static [&'static str] {
        SELECTABLE
    }

    pub fn label(self) -> String {
        match self.0 {
            Kind::Web(e) if e == encoding_rs::EUC_KR => "cp949".into(),
            Kind::Web(e) if e == encoding_rs::SHIFT_JIS => "cp932".into(),
            Kind::Web(e) if e == encoding_rs::GBK => "cp936".into(),
            Kind::Web(e) if e == encoding_rs::BIG5 => "cp950".into(),
            Kind::Web(e) if e == encoding_rs::IBM866 => "cp866".into(),
            Kind::Web(e) => e.name().to_ascii_lowercase(),
            Kind::Oem(i) => format!("cp{}", oem_tables::TABLES[i].0),
        }
    }

    /// Decode, replacing invalid sequences.
    pub fn decode(self, bytes: &[u8]) -> String {
        match self.0 {
            _ if !FULL => String::from_utf8_lossy(bytes).into_owned(),
            Kind::Web(e) => e.decode_without_bom_handling(bytes).0.into_owned(),
            Kind::Oem(i) => decode_oem(i, bytes),
        }
    }

    /// Decode, or `None` if the bytes are not valid in this encoding.
    pub fn decode_strict(self, bytes: &[u8]) -> Option<String> {
        match self.0 {
            _ if !FULL => std::str::from_utf8(bytes).ok().map(str::to_owned),
            Kind::Web(e) => e
                .decode_without_bom_handling_and_without_replacement(bytes)
                .map(|s| s.into_owned()),
            Kind::Oem(i) => {
                Some(decode_oem(i, bytes)).filter(|s| !s.contains(char::REPLACEMENT_CHARACTER))
            }
        }
    }

    /// Encode, or `None` if a character does not exist in this encoding.
    pub fn encode(self, text: &str) -> Option<Vec<u8>> {
        match self.0 {
            _ if !FULL => Some(text.as_bytes().to_vec()),
            // The web standard encodes "UTF-16LE" as UTF-8; do what we say.
            Kind::Web(e) if e == encoding_rs::UTF_16LE => {
                Some(text.encode_utf16().flat_map(u16::to_le_bytes).collect())
            }
            Kind::Web(e) => {
                let (bytes, _, lossy) = e.encode(text);
                (!lossy).then(|| bytes.into_owned())
            }
            Kind::Oem(i) => text
                .chars()
                .map(|c| match c {
                    '\0'..='\x7f' => Some(c as u8),
                    char::REPLACEMENT_CHARACTER => None,
                    _ => {
                        let position = oem_tables::TABLES[i].1.iter().position(|&t| t == c)?;
                        Some(position as u8 | 0x80)
                    }
                })
                .collect(),
        }
    }
}

fn decode_oem(index: usize, bytes: &[u8]) -> String {
    let table = &oem_tables::TABLES[index].1;
    bytes
        .iter()
        .map(|&b| match b {
            0..=0x7f => b as char,
            _ => table[usize::from(b & 0x7f)],
        })
        .collect()
}

impl fmt::Debug for CodePage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CodePage({})", self.label())
    }
}

/// The user's choice of how to decode names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NameEncoding {
    #[default]
    Auto,
    Fixed(CodePage),
}

/// Decodes the names of one archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NameDecoder {
    page: CodePage,
    /// Whether names that are valid UTF-8 are read as such at any rate.
    is_mixed: bool,
}

impl NameDecoder {
    /// Pick the encoding for an archive from all names lacking a Unicode mark.
    pub fn new<'a>(
        names: impl IntoIterator<Item = &'a [u8]>,
        encoding: NameEncoding,
        locale: Option<&str>,
    ) -> Self {
        let (page, is_mixed) = match encoding {
            _ if !FULL => (CodePage::UTF_8, false),
            NameEncoding::Fixed(page) => (page, false),
            NameEncoding::Auto => {
                let guess = detect::detect(names, &language_of(locale.unwrap_or_default()));
                (guess.page, guess.is_mixed)
            }
        };
        NameDecoder { page, is_mixed }
    }

    pub fn code_page(self) -> CodePage {
        self.page
    }

    pub fn decode(self, raw: &[u8]) -> String {
        // Some tools write UTF-8 without saying so, and add it to archives with
        // names of another kind.
        if self.page != CodePage::UTF_8
            && !raw.is_ascii()
            && let Ok(text) = std::str::from_utf8(raw)
            && (self.is_mixed || self.page.decode_strict(raw).is_none())
        {
            return text.to_owned();
        }
        self.page.decode(raw)
    }

    /// Decode a name from an archive that has `\` between folders, and put `/` there
    /// as everywhere in the engine. It has to be done in this order, because the byte
    /// of the backslash is also the second half of Chinese and Japanese characters.
    pub fn decode_windows_path(self, raw: &[u8]) -> String {
        self.decode(raw).replace('\\', "/")
    }
}

/// Reduce a locale (`ko_KR.UTF-8`, `zh-TW`...) to the language of its names.
fn language_of(locale: &str) -> String {
    let locale = locale.to_ascii_lowercase().replace('_', "-");
    let locale = locale.split(['.', '@']).next().unwrap_or_default();
    let mut parts = locale.split('-');
    let language = parts.next().unwrap_or_default();
    if language == "zh" && parts.any(|p| matches!(p, "tw" | "hk" | "mo" | "hant")) {
        return "zh-hant".to_owned();
    }
    // Close relatives with the same letters and code pages.
    match language {
        "nb" | "nn" => "no",
        "be" => "ru",
        "mk" => "sr",
        "bs" => "hr",
        "ur" => "fa",
        _ => language,
    }
    .to_owned()
}

/// Guess the encoding of a set of names.
pub fn detect<'a>(names: impl IntoIterator<Item = &'a [u8]>, locale: Option<&str>) -> CodePage {
    NameDecoder::new(names, NameEncoding::Auto, locale).code_page()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guess(page: CodePage, names: &[&str], locale: Option<&str>) -> CodePage {
        let raw: Vec<Vec<u8>> = names.iter().map(|n| page.encode(n).unwrap()).collect();
        detect(raw.iter().map(Vec::as_slice), locale)
    }

    #[test]
    fn labels_resolve() {
        for label in SELECTABLE {
            let page = CodePage::for_label(label).unwrap_or_else(|| panic!("{label}"));
            assert_eq!(CodePage::for_label(&page.label()), Some(page), "{label}");
        }
        assert_eq!(CodePage::for_label(" 949 "), Some(CodePage::KOREAN));
        assert_eq!(CodePage::for_label("CP437"), Some(CodePage::DOS));
        assert_eq!(CodePage::for_number(949), Some(CodePage::KOREAN));
        assert_eq!(CodePage::for_number(1252), Some(CodePage::WESTERN));
        assert_eq!(CodePage::for_label("nonsense"), None);
    }

    #[test]
    fn oem_pages_round_trip() {
        let text = "Ü└é ñ";
        let bytes = CodePage::DOS.encode(text).unwrap();
        assert_eq!(bytes, [0x9a, 0xc0, 0x82, b' ', 0xa4]);
        assert_eq!(CodePage::DOS.decode_strict(&bytes).unwrap(), text);
        assert_eq!(CodePage::DOS.encode("한"), None);
    }

    #[test]
    fn utf8_wins_when_valid() {
        assert_eq!(detect(["한글".as_bytes()], Some("ko")), CodePage::UTF_8);
        assert_eq!(detect([&b"plain.txt"[..]], None), CodePage::UTF_8);
    }

    #[test]
    fn short_native_names_are_recognised() {
        for name in ["한글", "새 폴더", "사진.jpg", "문서", "가", "뷁", "뷁.txt"] {
            assert_eq!(
                guess(CodePage::KOREAN, &[name], Some("ko-KR")),
                CodePage::KOREAN,
                "{name}"
            );
        }
        for name in ["写真", "新しいフォルダー", "テスト.txt"] {
            assert_eq!(
                guess(CodePage::JAPANESE, &[name], Some("ja_JP.UTF-8")),
                CodePage::JAPANESE,
                "{name}"
            );
        }
        for name in ["新建文件夹", "照片", "测试.txt", "猫", "猫.txt"] {
            assert_eq!(
                guess(CodePage::CHINESE_SIMPLIFIED, &[name], Some("zh-CN")),
                CodePage::CHINESE_SIMPLIFIED,
                "{name}"
            );
        }
        for name in ["新增資料夾", "測試.txt"] {
            assert_eq!(
                guess(CodePage::CHINESE_TRADITIONAL, &[name], Some("zh-TW")),
                CodePage::CHINESE_TRADITIONAL,
                "{name}"
            );
        }
    }

    /// They hardly occur in an encyclopedia, but in the names of pictures and songs.
    #[test]
    fn what_people_write_for_fun_is_recognised() {
        for name in [
            "ㅋㅋㅋ.jpg",
            "ㅎㅎ.txt",
            "ㅠㅠ.png",
            "ㅇㅇ.txt",
            "아 ㅋㅋ.jpg",
        ] {
            assert_eq!(
                guess(CodePage::KOREAN, &[name], Some("ko-KR")),
                CodePage::KOREAN,
                "{name}"
            );
        }
        for name in ["ﾃｽﾄ.txt", "ｼｬｼﾝ.jpg", "ﾃﾞｰﾀ.csv"] {
            assert_eq!(
                guess(CodePage::JAPANESE, &[name], Some("ja-JP")),
                CodePage::JAPANESE,
                "{name}"
            );
        }
    }

    #[test]
    fn foreign_archives_are_recognised_without_a_matching_locale() {
        let korean = [
            "우리 가족 여행 사진 모음.zip",
            "2023년 연간 보고서 최종본.hwp",
            "회의록/회의 자료 정리.txt",
        ];
        assert_eq!(
            guess(CodePage::KOREAN, &korean, Some("en-US")),
            CodePage::KOREAN
        );
        let japanese = ["家族旅行の写真.zip", "会議の資料/議事録.txt", "ゲーム.exe"];
        assert_eq!(
            guess(CodePage::JAPANESE, &japanese, Some("ko-KR")),
            CodePage::JAPANESE
        );
    }

    #[test]
    fn western_names_distinguish_dos_from_windows() {
        let names = ["Müller Überweisung.txt", "Käse für Jörg.doc"];
        // These letters are the same in both code pages for DOS.
        let latin_1 = CodePage::for_number(850).unwrap();
        assert_eq!(guess(CodePage::DOS, &names, Some("de")), latin_1);
        assert_eq!(
            guess(CodePage::WESTERN, &names, Some("de")),
            CodePage::WESTERN
        );
    }

    #[test]
    fn names_that_can_only_be_utf8_are_read_as_such() {
        let decoder = NameDecoder::new([], NameEncoding::Fixed(CodePage::JAPANESE), None);
        let name = "ご.txt".as_bytes();
        assert_eq!(CodePage::JAPANESE.decode_strict(name), None);
        assert_eq!(decoder.decode(name), "ご.txt");
        // This is a name in both.
        let name = "é".as_bytes();
        assert_eq!(decoder.decode(name), "ﾃｩ");
    }

    #[test]
    fn half_a_character_does_not_separate_folders() {
        let path = "図表\\ソース\\能.txt";
        let raw = CodePage::JAPANESE.encode(path).unwrap();
        assert!(raw.iter().filter(|&&byte| byte == b'\\').count() > 2);
        let decoder = NameDecoder::new([&*raw], NameEncoding::Auto, Some("ja"));
        assert_eq!(decoder.decode_windows_path(&raw), "図表/ソース/能.txt");
    }

    #[test]
    fn a_fixed_choice_is_respected() {
        let decoder = NameDecoder::new(
            ["한글".as_bytes()],
            NameEncoding::Fixed(CodePage::DOS),
            Some("ko"),
        );
        assert_eq!(decoder.code_page(), CodePage::DOS);
    }

    #[test]
    fn locales_are_normalised() {
        assert_eq!(language_of("ko_KR.UTF-8"), "ko");
        assert_eq!(language_of("zh-Hant-HK"), "zh-hant");
        assert_eq!(language_of("zh_CN"), "zh");
        assert_eq!(language_of("C"), "c");
    }
}
