//! The texts in `locales`, and how numbers are written. The window has the same tests for
//! its part of them, in `apps/desktop/src/lib/i18n`.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use babydeer_app::{
    i18n::{self, Texts},
    text,
};
use regex::Regex;
use serde_json::Value;
use walkdir::WalkDir;

const KB: f64 = 1024.0;
const MB: f64 = 1024.0 * KB;
const GB: f64 = 1024.0 * MB;

fn texts(code: &str) -> Texts {
    Texts::new(i18n::available().find(|l| l.code == code).unwrap())
}

#[test]
fn sizes_have_three_digits() {
    let (english, korean) = (texts("en"), texts("ko"));
    let expected = [
        (0.0, "0 B"),
        (1023.0, "1,023 B"),
        (KB, "1 KB"),
        (1.5 * MB, "1.5 MB"),
        (1.244 * GB, "1.24 GB"),
        (38.26 * MB, "38.3 MB"),
        (981.4 * MB, "981 MB"),
        // Four digits move on to the next unit.
        (999.0 * KB, "999 KB"),
        (1010.0 * KB, "0.986 MB"),
        (999.6 * MB, "0.976 GB"),
    ];
    for (bytes, text) in expected {
        assert_eq!(english.size(bytes as u64), text);
    }
    assert_eq!(korean.size((1.5 * MB) as u64), "1.5MB");
    assert_eq!(korean.speed((310.0 * MB) as u64), "초당 310MB");
}

#[test]
fn durations_are_as_exact_as_people_need_them() {
    let expected = [
        (0.2, "1 second"),
        (8.4, "8 seconds"),
        (59.7, "1 minute"),
        (150.0, "3 minutes"),
        (3600.0, "1 hour"),
        (3900.0, "1 hour 5 min"),
        (7199.0, "2 hours"),
    ];
    for (seconds, text) in expected {
        assert_eq!(texts("en").duration(seconds), text, "{seconds}");
    }
}

#[test]
fn numbers_choose_the_form_of_a_word() {
    let files = |code: &str, count: u64| text!(texts(code), "common.files", count = count);
    assert_eq!(files("en", 1), "1 file");
    assert_eq!(files("en", 0), "0 files");
    assert_eq!(files("en", 200_000), "200,000 files");
    assert_eq!(files("ko", 1), "파일 1개");
    assert_eq!(text!(texts("ko"), "common.nothing"), "common.nothing");
}

/// All texts of a language, with the placeholders in them.
fn read(code: &str) -> BTreeMap<String, BTreeSet<String>> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../locales")
        .join(code);
    let placeholder = Regex::new(r"\{\w+\}").unwrap();
    let mut all = BTreeMap::new();
    for file in fs::read_dir(folder).unwrap().map(Result::unwrap) {
        let path = file.path();
        // Self-extracting programs should be small, so they speak only some languages.
        if path.ends_with("sfx.json") {
            continue;
        }
        let content = fs::read(&path).unwrap();
        let content: BTreeMap<String, Value> = serde_json::from_slice(&content).unwrap();
        for (key, message) in content {
            let key = format!("{}.{key}", path.file_stem().unwrap().display());
            let forms: Vec<&str> = match &message {
                Value::String(text) => vec![text],
                Value::Object(forms) => {
                    assert!(forms.contains_key("other"), "{code}: {key}");
                    forms.values().map(|form| form.as_str().unwrap()).collect()
                }
                other => panic!("{code}: {key} is {other}"),
            };
            let found = forms.iter().flat_map(|form| placeholder.find_iter(form));
            all.insert(key, found.map(|p| p.as_str().to_owned()).collect());
        }
    }
    all
}

#[test]
fn every_language_has_all_texts() {
    let english = read("en");
    for language in i18n::available() {
        let own = read(language.code);
        let keys = |of: &BTreeMap<String, _>| of.keys().cloned().collect::<BTreeSet<_>>();
        let different: Vec<_> = keys(&own)
            .symmetric_difference(&keys(&english))
            .cloned()
            .collect();
        assert!(different.is_empty(), "{}: {different:?}", language.code);
        for (key, placeholders) in &own {
            let unknown: Vec<_> = placeholders.difference(&english[key]).collect();
            assert!(
                unknown.is_empty(),
                "{}: {unknown:?} in {key}",
                language.code
            );
        }
    }
}

/// Without a text, a harmless hint would look like a bug in the program.
#[test]
fn every_warning_has_a_text() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let warning = Regex::new(r#"\bwarn(?:ing)?\(\s*"([a-z_]+)"\s*,"#).unwrap();
    let mut codes = BTreeSet::new();
    for file in WalkDir::new(crates).into_iter().map(Result::unwrap) {
        let path = file.path();
        let is_source = path.components().any(|part| part.as_os_str() == "src");
        if !is_source || path.extension().is_none_or(|extension| extension != "rs") {
            continue;
        }
        let source = fs::read_to_string(path).unwrap();
        // Tests may invent some.
        let source = source.split("#[cfg(test)]").next().unwrap();
        codes.extend(
            warning
                .captures_iter(source)
                .map(|found| found[1].to_owned()),
        );
    }
    assert!(codes.contains("skipped_link"), "{codes:?}");
    let has_text = |code: &&String| texts("en").has(&format!("errors.{code}"));
    let missing: Vec<_> = codes.iter().filter(|code| !has_text(code)).collect();
    assert!(missing.is_empty(), "locales/*/errors.json lack {missing:?}");
}
