//! Texts in the language of the user, from `locales/*/sfx.json`.

type Language = (&'static str, &'static [(&'static str, &'static str)]);

static LANGUAGES: &[Language] = include!(concat!(env!("OUT_DIR"), "/texts.rs"));

/// The texts of a language. What it lacks is in English.
#[derive(Debug, Clone, Copy)]
pub struct Texts {
    own: &'static [(&'static str, &'static str)],
}

impl Texts {
    /// `ko` is right for `ko-KR`.
    pub fn new(language: &str) -> Texts {
        let find = |code: &str| {
            let mut all = LANGUAGES.iter();
            all.find(|(own, _)| own.eq_ignore_ascii_case(code))
        };
        let short = language.split(['-', '_']).next().unwrap_or_default();
        let found = find(language)
            .or_else(|| find(short))
            .or_else(|| find("en"));
        Texts {
            own: found.map_or(&[], |(_, texts)| texts),
        }
    }

    pub fn get(&self, key: &'static str) -> &'static str {
        self.find(key).unwrap_or(key)
    }

    pub fn find(&self, key: &str) -> Option<&'static str> {
        let english = LANGUAGES.iter().find(|(code, _)| *code == "en");
        let english = english.map_or(&[][..], |(_, texts)| texts);
        let mut all = self.own.iter().chain(english);
        all.find(|(own, _)| *own == key).map(|(_, text)| *text)
    }

    /// A text with values for its placeholders, `{name}`.
    pub fn fill(&self, key: &'static str, values: &[(&str, &str)]) -> String {
        let mut text = String::new();
        let mut rest = self.get(key);
        // From left to right, so that a value is never taken for a placeholder.
        while let Some((before, after)) = rest.split_once('{') {
            text.push_str(before);
            let known = after.split_once('}').and_then(|(name, after)| {
                let (_, value) = values.iter().find(|(own, _)| *own == name)?;
                Some((value, after))
            });
            match known {
                Some((value, after)) => {
                    text.push_str(value);
                    rest = after;
                }
                None => {
                    text.push('{');
                    rest = after;
                }
            }
        }
        text.push_str(rest);
        text
    }
}

/// Size for people, with three digits.
#[cfg(any(windows, test))]
pub fn size(bytes: u64) -> String {
    let mut number = bytes as f64;
    let mut unit = "B";
    for larger in ["KB", "MB", "GB", "TB"] {
        if number < 999.5 {
            break;
        }
        number /= 1024.0;
        unit = larger;
    }
    let digits = match number {
        _ if unit == "B" || number >= 99.95 => 0,
        n if n >= 9.995 => 1,
        _ => 2,
    };
    format!("{number:.digits$} {unit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_fall_back_to_english() {
        let cancel = |language| Texts::new(language).get("cancel");
        assert_eq!(cancel("en-US"), "Cancel");
        assert_eq!(cancel("ko-KR"), "취소");
        assert_eq!(cancel("tlh"), "Cancel");
        assert_eq!(Texts::new("ko").get("no such text"), "no such text");
    }

    #[test]
    fn translations_are_complete() {
        let (_, english) = LANGUAGES.iter().find(|(code, _)| *code == "en").unwrap();
        let placeholders = |text: &str| {
            let parts = text.split('{').skip(1);
            let mut names: Vec<String> = parts
                .map(|p| p.split('}').next().unwrap().to_owned())
                .collect();
            names.sort();
            names
        };
        for (code, texts) in LANGUAGES {
            let keys =
                |texts: &[(&'static str, _)]| texts.iter().map(|(key, _)| *key).collect::<Vec<_>>();
            assert_eq!(keys(texts), keys(english), "{code}");
            for ((key, text), (_, original)) in texts.iter().zip(*english) {
                assert_eq!(placeholders(text), placeholders(original), "{code}: {key}");
            }
        }
    }

    #[test]
    fn values_are_not_searched_for_placeholders() {
        let texts = Texts {
            own: &[("a", "{x} and {y} {z}")],
        };
        let filled = texts.fill("a", &[("x", "{y}"), ("y", "2")]);
        assert_eq!(filled, "{y} and 2 {z}");
    }

    #[test]
    fn sizes_have_three_digits() {
        let sizes = [0, 999, 1000, 1536, 40_000_000, 5 << 30].map(size);
        assert_eq!(
            sizes,
            ["0 B", "999 B", "0.98 KB", "1.50 KB", "38.1 MB", "5.00 GB"]
        );
    }
}
