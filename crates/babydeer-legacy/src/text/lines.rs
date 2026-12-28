//! Going through a text of any size line by line.

use babydeer_core::{
    ctx::Ctx,
    error::Result,
    source::{SharedSource, SourceExt},
};

/// Where a line is, without the characters that end it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Line {
    pub start: u64,
    pub end: u64,
    /// Where the next line starts.
    pub next: u64,
}

/// Lines end with LF, CR LF, or CR alone as on old Macintosh computers.
pub(super) struct Lines<'a> {
    source: SharedSource,
    ctx: &'a Ctx,
    /// A stretch of the text and where it begins.
    buf: Vec<u8>,
    start: u64,
    /// Where the next line starts.
    at: u64,
    /// The beginning of the present line.
    text: Vec<u8>,
}

/// More of a line is not kept. The formats have short lines, apart from Base64 that is
/// not divided into lines, and there the beginning is enough.
const MAX_TEXT: usize = 4096;

impl<'a> Lines<'a> {
    pub fn new(source: &SharedSource, ctx: &'a Ctx) -> Self {
        Lines {
            source: SharedSource::clone(source),
            ctx,
            buf: Vec::new(),
            start: 0,
            at: 0,
            text: Vec::new(),
        }
    }

    pub fn source(&self) -> &SharedSource {
        &self.source
    }

    /// The beginning of the line that was returned last.
    pub fn text(&self) -> &[u8] {
        &self.text
    }

    pub fn position(&self) -> u64 {
        self.at
    }

    /// Go on at another place.
    pub fn go_to(&mut self, position: u64) {
        self.at = position;
    }

    /// The text from `position` on that is in memory. Empty at the end.
    fn rest(&mut self, position: u64) -> Result<&[u8]> {
        const STEP: usize = 64 * 1024;
        let offset = position.checked_sub(self.start);
        let offset = offset.and_then(|offset| usize::try_from(offset).ok());
        let offset = match offset.filter(|offset| *offset < self.buf.len()) {
            Some(offset) => offset,
            None => {
                self.ctx.check_cancelled()?;
                self.buf = self.source.read_up_to_at(position, STEP)?;
                self.start = position;
                0
            }
        };
        Ok(&self.buf[offset..])
    }

    pub fn next(&mut self) -> Result<Option<Line>> {
        let start = self.at;
        let mut text = std::mem::take(&mut self.text);
        text.clear();
        let mut at = start;
        let end = loop {
            let rest = self.rest(at)?;
            if rest.is_empty() {
                break at;
            }
            let len = rest.iter().position(|c| matches!(c, b'\n' | b'\r'));
            let part = &rest[..len.unwrap_or(rest.len())];
            let room = MAX_TEXT - text.len();
            text.extend(&part[..part.len().min(room)]);
            at += part.len() as u64;
            if len.is_some() {
                break at;
            }
        };
        self.text = text;
        let mut next = end;
        if self.rest(next)?.first() == Some(&b'\r') {
            next += 1;
        }
        if self.rest(next)?.first() == Some(&b'\n') {
            next += 1;
        }
        self.at = next;
        Ok((next > start).then_some(Line { start, end, next }))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn lines_of_all_systems_are_told_apart() {
        let long = "x".repeat(200_000);
        let text = format!("one\r\ntwo\n\nfour\rfive{long}\nsix");
        let source: SharedSource = Arc::new(text.clone().into_bytes());
        let ctx = Ctx::default();
        let mut lines = Lines::new(&source, &ctx);
        let mut found = Vec::new();
        while let Some(line) = lines.next().unwrap() {
            found.push(&text[line.start as usize..line.end as usize]);
        }
        let five = format!("five{long}");
        assert_eq!(found, ["one", "two", "", "four", &five, "six"]);
    }
}
