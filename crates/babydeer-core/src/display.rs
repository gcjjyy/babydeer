//! Showing names and other text from archives.
//!
//! A file name may contain characters that nobody sees, that turn the text around
//! them ("gpj.exe" shown as "exe.jpg") or that control a terminal. People have to
//! see the name as it is before they decide anything, and so does a language model
//! that reads the output. Front ends pass everything that comes from an archive
//! through [`visible`] before they show it, and keep the original for themselves.

use std::borrow::Cow;

/// The text with everything that is not visible written as an escape like
/// `\u{202e}`. Ordinary names, whatever the language, are not changed.
pub fn visible(text: &str) -> Cow<'_, str> {
    if !text.contains(may_be_hidden) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut before = None;
    for c in text.chars() {
        if is_hidden(before.replace(c), c) {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// Whether [`visible`] writes a character as an escape when it follows another one.
/// For other kinds of escapes, such as those of JSON.
pub fn is_hidden(before: Option<char>, c: char) -> bool {
    may_be_hidden(c) && !before.is_some_and(|before| is_part_of(before, c))
}

/// Controls, separators of lines and paragraphs, marks for annotations, and what has
/// the property `Default_Ignorable_Code_Point` in Unicode. Among the latter are the
/// controls of the writing direction, joiners, the fillers for Hangul, which look
/// like a space but count as letters, and a second alphabet that is always invisible.
fn may_be_hidden(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
            | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// Emoji, Persian, Khmer and Mongolian need joiners and variation selectors. One of
/// them after another character is ordinary text, several in a row are hidden data.
fn is_part_of(before: char, c: char) -> bool {
    let is_selector = |c| matches!(c, '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}');
    let is_joiner = matches!(
        c,
        '\u{34f}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{200c}' | '\u{200d}'
    );
    match before {
        // The emoji for keys: "1", a selector and a frame.
        '0'..='9' | '#' | '*' => c == '\u{fe0f}',
        _ if before.is_ascii() => false,
        _ if may_be_hidden(before) => c == '\u{200d}' && is_selector(before),
        _ => is_joiner || is_selector(c),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_hidden_becomes_visible() {
        for (text, expected) in [
            ("gpj\u{202e}exe.jpg", r"gpj\u{202e}exe.jpg"),
            ("a\u{1b}[2J\u{9b}1m\nb", r"a\u{1b}[2J\u{9b}1m\u{a}b"),
            ("\u{3164}.exe", r"\u{3164}.exe"),
            ("\u{ffa0}\u{115f}", r"\u{ffa0}\u{115f}"),
            (
                "a\u{200b}b\u{ad}\u{200f}\u{61c}",
                r"a\u{200b}b\u{ad}\u{200f}\u{61c}",
            ),
            ("a\u{e0041}\u{e0042}", r"a\u{e0041}\u{e0042}"),
            ("a\u{200d}b\u{fe0f}", r"a\u{200d}b\u{fe0f}"),
            (
                "😀\u{fe0f}\u{fe01}\u{e0101}",
                "😀\u{fe0f}\\u{fe01}\\u{e0101}",
            ),
        ] {
            assert_eq!(visible(text), expected);
        }
    }

    #[test]
    fn ordinary_names_stay_as_they_are() {
        for name in [
            "사진 (1).jpg",
            "\u{1112}\u{1161}\u{11ab}.txt",
            "写真\u{3000}２.png",
            "👨\u{200d}👩\u{200d}👧 ❤\u{fe0f}\u{200d}🔥.gif",
            "1\u{fe0f}\u{20e3}.txt",
            "می\u{200c}خواهم.doc",
            "葛\u{e0100}城.txt",
            "back\\slash",
        ] {
            assert!(matches!(visible(name), Cow::Borrowed(_)) || visible(name) == name);
        }
    }
}
