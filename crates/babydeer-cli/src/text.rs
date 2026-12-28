//! Text for terminals: names that cannot do any harm, columns that line up.

use std::{borrow::Cow, io, path::Path};

use babydeer_core::display::is_hidden;
pub use babydeer_core::display::visible;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Like [`visible`] for text of several lines.
pub fn visible_lines(text: &str) -> impl Iterator<Item = String> + '_ {
    let clean = |line: &str| visible(&line.replace('\t', "    ")).into_owned();
    text.lines().map(clean)
}

/// Writes JSON in which everything that is not visible is an escape like `\u202e`. The
/// value stays the same, but a terminal cannot be confused and a reader is not
/// deceived.
#[derive(Debug)]
pub struct Escaping<W> {
    out: W,
    before: Option<char>,
    /// Escape everything but English letters, because the reader expects some other
    /// encoding.
    ascii: bool,
}

impl<W: io::Write> Escaping<W> {
    pub fn new(out: W) -> Self {
        Escaping {
            out,
            before: None,
            ascii: !babydeer_platform::console_is_utf8(),
        }
    }
}

impl<W: io::Write> io::Write for Escaping<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        // serde_json writes whole pieces of text. The only control characters it does
        // not escape itself are the new lines between the values.
        let text = std::str::from_utf8(data).map_err(io::Error::other)?;
        let mut done = 0;
        for (i, c) in text.char_indices() {
            let before = self.before.replace(c);
            if c == '\n' || !(is_hidden(before, c) || self.ascii && !c.is_ascii()) {
                continue;
            }
            self.out.write_all(&data[done..i])?;
            for unit in c.encode_utf16(&mut [0; 2]) {
                write!(self.out, "\\u{unit:04x}")?;
            }
            done = i + c.len_utf8();
        }
        self.out.write_all(&data[done..])?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Columns a text takes up. Korean, Chinese and Japanese characters take two,
/// the colours this program adds take none.
pub fn width(text: &str) -> usize {
    let mut parts = text.split('\x1b');
    let first = parts.next().unwrap_or_default();
    let rest = parts.map(|part| part.split_once('m').map_or(part, |(_, text)| text));
    first.width() + rest.map(str::width).sum::<usize>()
}

pub fn pad_right(text: &str, columns: usize) -> String {
    let missing = columns.saturating_sub(width(text));
    format!("{text}{}", " ".repeat(missing))
}

pub fn pad_left(text: &str, columns: usize) -> String {
    let missing = columns.saturating_sub(width(text));
    format!("{}{text}", " ".repeat(missing))
}

/// A path as it is best shown to somebody working in this folder.
pub fn short_path(path: &str) -> Cow<'_, str> {
    let Ok(here) = std::env::current_dir() else {
        return Cow::Borrowed(path);
    };
    match Path::new(path).strip_prefix(&here) {
        Ok(rest) if rest.as_os_str().is_empty() => Cow::Borrowed("."),
        Ok(rest) => Cow::Owned(rest.display().to_string()),
        Err(_) => Cow::Borrowed(path),
    }
}

/// Shorten a path to a number of columns. The end tells more than the beginning.
pub fn shorten(text: &str, columns: usize) -> String {
    if width(text) <= columns {
        return text.to_owned();
    }
    let room = columns.saturating_sub(1);
    let mut used = 0;
    let mut start = text.len();
    for (i, c) in text.char_indices().rev() {
        used += c.width().unwrap_or(0);
        if used > room {
            break;
        }
        start = i;
    }
    if columns == 0 {
        String::new()
    } else {
        format!("…{}", &text[start..])
    }
}

/// Shorten a sentence to a number of columns by leaving out its end.
pub fn cut(text: &str, columns: usize) -> String {
    if width(text) <= columns {
        return text.to_owned();
    }
    let mut used = 1;
    let fits = |c: &char| {
        used += c.width().unwrap_or(0);
        used <= columns
    };
    let mut line: String = text.chars().take_while(fits).collect();
    if columns > 0 {
        line.push('…');
    }
    line
}

/// Break a text into lines of at most so many columns. Languages written
/// without spaces may break anywhere.
pub fn wrap(text: &str, columns: usize) -> Vec<String> {
    let columns = columns.max(10);
    let mut lines = vec![String::new()];
    for word in text.split(' ') {
        let line = lines.last_mut().expect("there is always one");
        let space = usize::from(!line.is_empty());
        if width(line) + space + width(word) <= columns {
            line.extend(std::iter::repeat_n(' ', space));
            line.push_str(word);
            continue;
        }
        if !line.is_empty() {
            lines.push(String::new());
        }
        for c in word.chars() {
            let line = lines.last_mut().expect("there is always one");
            if width(line) + c.width().unwrap_or(0) > columns {
                lines.push(String::new());
            }
            lines.last_mut().expect("there is always one").push(c);
        }
    }
    lines
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
}

/// Rows with columns as wide as their longest cell.
#[derive(Debug, Default)]
pub struct Table {
    align: Vec<Align>,
    rows: Vec<Vec<String>>,
}

impl Table {
    pub fn new(align: impl Into<Vec<Align>>) -> Self {
        Table {
            align: align.into(),
            rows: Vec::new(),
        }
    }

    pub fn row(&mut self, cells: impl IntoIterator<Item = String>) {
        self.rows.push(cells.into_iter().collect());
    }

    /// The lines, without spaces at their ends.
    pub fn lines(&self) -> impl Iterator<Item = String> + '_ {
        let mut widths = vec![0; self.align.len()];
        for row in &self.rows {
            for (cell, widest) in row.iter().zip(&mut widths) {
                *widest = width(cell).max(*widest);
            }
        }
        self.rows.iter().map(move |row| {
            let mut line = String::new();
            for (i, (cell, align)) in row.iter().zip(&self.align).enumerate() {
                if i > 0 {
                    line.push_str("  ");
                }
                line.push_str(&match align {
                    Align::Left => pad_right(cell, widths[i]),
                    Align::Right => pad_left(cell, widths[i]),
                });
            }
            line.truncate(line.trim_end().len());
            line
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_line_up_with_wide_characters() {
        let mut table = Table::new([Align::Left, Align::Right, Align::Left]);
        table.row(["형식", "1", "x"].map(String::from));
        table.row(["Format", "200", "긴 이름"].map(String::from));
        table.row(["\x1b[1ma\x1b[0m", "\x1b[2m5\x1b[0m", ""].map(String::from));
        let lines: Vec<_> = table.lines().collect();
        assert_eq!(lines[..2], ["형식      1  x", "Format  200  긴 이름"]);
        assert_eq!(lines[2], "\x1b[1ma\x1b[0m         \x1b[2m5\x1b[0m");
    }

    #[test]
    fn long_paths_keep_their_end() {
        assert_eq!(shorten("folder/file.txt", 9), "…file.txt");
        assert_eq!(shorten("폴더/파일", 6), "…/파일");
        assert_eq!(shorten("폴더/파일", 5), "…파일");
        assert_eq!(shorten("abc", 3), "abc");
        assert_eq!(shorten("abc", 0), "");
        assert_eq!(cut("한글 문장입니다", 8), "한글 문…");
        assert_eq!(cut("abc", 3), "abc");
    }

    #[test]
    fn paragraphs_are_wrapped() {
        assert_eq!(wrap("one two three four", 10), ["one two", "three four"]);
        assert_eq!(wrap("가나다라마바사", 10), ["가나다라마", "바사"]);
    }
}
