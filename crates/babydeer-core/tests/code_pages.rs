//! How often names from old computers are read correctly, with the names in
//! `fixtures/file_names.txt`. Run with `--nocapture` to see the numbers.

use babydeer_core::{
    charset::{CodePage, NameDecoder, NameEncoding},
    testing::Rng,
};
use unicode_normalization::UnicodeNormalization;

const SIZES: [usize; 3] = [1, 3, 10];
/// Archives with several names that are put together for each number of names.
const SAMPLES: usize = 12;

struct Language {
    locale: &'static str,
    pages: Vec<&'static str>,
    names: Vec<&'static str>,
}

fn languages() -> Vec<Language> {
    let mut out: Vec<Language> = Vec::new();
    let lines = include_str!("fixtures/file_names.txt").lines();
    for line in lines.filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(head) = line.strip_prefix('[') {
            let mut words = head.trim_end_matches(']').split(' ');
            out.push(Language {
                locale: words.next().unwrap(),
                pages: words.collect(),
                names: Vec::new(),
            });
        } else {
            out.last_mut().unwrap().names.extend(line.split('|'));
        }
    }
    out
}

/// Encode a name as a program of that time would have done it.
fn encode(page: CodePage, name: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for c in name.chars() {
        match page.encode(c.encode_utf8(&mut [0; 4])) {
            Some(bytes) => out.extend(bytes),
            None => {
                // windows-1258 has Vietnamese tones as separate characters.
                let is_tone = |c: &char| "\u{300}\u{301}\u{303}\u{309}\u{323}".contains(*c);
                let (tones, vowel): (String, String) = c.nfd().partition(is_tone);
                out.extend(page.encode(&vowel.nfc().collect::<String>())?);
                out.extend(page.encode(&tones)?);
            }
        }
    }
    Some(out)
}

/// Archives with `size` names that are not all ASCII, in their encoded form.
fn archives<'a>(
    names: &[&'a str],
    page: CodePage,
    size: usize,
    rng: &mut Rng,
) -> Vec<Vec<(&'a str, Vec<u8>)>> {
    let mut names: Vec<_> = names
        .iter()
        .filter_map(|&n| Some((n, encode(page, n)?)))
        .filter(|(_, raw)| !raw.is_ascii())
        .collect();
    if size == 1 {
        return names.into_iter().map(|n| vec![n]).collect();
    }
    (0..SAMPLES)
        .map(|_| {
            for i in 0..size {
                let other = i + rng.below(names.len() - i);
                names.swap(i, other);
            }
            names[..size].to_vec()
        })
        .collect()
}

fn is_read_correctly(archive: &[(&str, Vec<u8>)], locale: &str) -> bool {
    let raw = archive.iter().map(|(_, raw)| raw.as_slice());
    let decoder = NameDecoder::new(raw, NameEncoding::Auto, Some(locale));
    archive
        .iter()
        .all(|(name, raw)| decoder.decode(raw).nfc().eq(name.nfc()))
}

/// Percentage of archives that are read correctly, by the number of names.
type Shares = [f64; SIZES.len()];

#[test]
fn code_pages_are_recognised() {
    let elsewhere = [
        "ko-KR", "ja-JP", "zh-CN", "zh-TW", "ru-RU", "de-DE", "en-US", "tr-TR", "ar-SA", "pl-PL",
    ];
    let mut rng = Rng(1);
    let mut measure = |names: &[&str], page: CodePage, locales: &[&str]| -> Shares {
        SIZES.map(|size| {
            let archives = archives(names, page, size, &mut rng);
            let correct = archives.iter().zip(locales.iter().cycle());
            let correct = correct.filter(|(archive, locale)| is_read_correctly(archive, locale));
            100.0 * correct.count() as f64 / archives.len() as f64
        })
    };
    let mut rows = Vec::new();
    for language in languages() {
        let locale = language.locale;
        let others: Vec<&str> = elsewhere.into_iter().filter(|l| *l != locale).collect();
        for label in language.pages.iter().chain(&["utf-8"]) {
            let page = CodePage::for_label(label).unwrap();
            let native = measure(&language.names, page, &[locale]);
            let foreign = measure(&language.names, page, &others);
            rows.push((format!("{locale} {label}"), native, foreign));
        }
    }

    println!(
        "{:20} read at home, read elsewhere: with {SIZES:?} names",
        ""
    );
    for (what, native, foreign) in &rows {
        println!("{what:20} {native:>5.0?} {foreign:>5.0?}");
    }
    let mean = |shares: fn(&(String, Shares, Shares)) -> Shares| -> Shares {
        let sum = |i| rows.iter().map(|row| shares(row)[i]).sum::<f64>();
        std::array::from_fn(|i| sum(i) / rows.len() as f64)
    };
    let (native, foreign) = (mean(|row| row.1), mean(|row| row.2));
    println!("{:20} {native:>5.1?} {foreign:>5.1?}", "mean");

    let is_reached = |found: Shares, wanted: Shares| found.iter().zip(wanted).all(|(f, w)| *f >= w);
    assert!(is_reached(native, [97.0, 98.0, 99.0]), "{native:?}");
    assert!(is_reached(foreign, [80.0, 95.0, 99.0]), "{foreign:?}");
    for (what, native, foreign) in rows {
        // Wrong characters are worse for them, because not even a part of a name
        // is readable then.
        if ["ko-KR", "ja-JP cp932", "zh"]
            .iter()
            .any(|start| what.starts_with(start))
        {
            assert!(
                is_reached(native, [97.0, 100.0, 100.0]),
                "{what}: {native:?}"
            );
            assert!(
                is_reached(foreign, [88.0, 100.0, 100.0]),
                "{what}: {foreign:?}"
            );
        }
    }
}

#[test]
fn unicode_is_recognised_in_any_script() {
    let names = [
        "मेरी तस्वीरें.jpg",
        "সংগীত",
        "ჩემი დოკუმენტები.txt",
        "Լուսանկարներ.zip",
        "ឯកសារ.pdf",
        "ሰነዶች",
        "😀.txt",
        "∑ ≠ ∏",
        // As macOS stores it.
        "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.txt",
        "ブ\u{3099}ック.txt",
        "Bu\u{308}cher",
    ];
    for name in names {
        for locale in ["ko-KR", "ja-JP", "zh-CN", "th-TH", "de-DE", "C"] {
            let archive = [(name, name.as_bytes().to_vec())];
            assert!(is_read_correctly(&archive, locale), "{name} with {locale}");
        }
    }
}

#[test]
fn archives_may_contain_names_from_two_systems() {
    let mut rng = Rng(2);
    let mut found = 0;
    let languages = languages();
    let mixed = ["ko-KR", "ja-JP", "zh-TW", "ru-RU", "el-GR"];
    for language in languages.iter().filter(|l| mixed.contains(&l.locale)) {
        let page = CodePage::for_label(language.pages[0]).unwrap();
        for mut archive in archives(&language.names, page, 10, &mut rng) {
            for (name, raw) in archive.iter_mut().skip(5) {
                *raw = name.as_bytes().to_vec();
            }
            found += u32::from(is_read_correctly(&archive, language.locale));
        }
    }
    assert!(
        found as usize >= mixed.len() * SAMPLES * 95 / 100,
        "{found}"
    );
}

#[test]
fn a_name_that_was_cut_off_does_not_spoil_the_others() {
    let names = ["여름휴가 사진.jpg", "긴 이름을 가진 파일", "회의록.hwp"];
    let mut raw = names.map(|name| name.as_bytes().to_vec());
    raw[1].pop();
    let decoder = NameDecoder::new(
        raw.iter().map(Vec::as_slice),
        NameEncoding::Auto,
        Some("ko"),
    );
    assert_eq!(decoder.code_page(), CodePage::UTF_8);
    let read = raw.map(|raw| decoder.decode(&raw));
    assert_eq!([&*read[0], &*read[2]], [names[0], names[2]]);
    assert_eq!(read[1], "긴 이름을 가진 파\u{fffd}");
}
