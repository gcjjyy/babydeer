//! Finding text in the files of an archive.

use std::{
    collections::VecDeque,
    io::Read,
    path::{Path, PathBuf},
};

use babydeer_core::{
    Entry, Error, Result,
    reader::{Flow, Selection},
};
use regex::{Regex, RegexBuilder};
use serde::Serialize;

use super::{Access, Control, Report, Run, Stop, Work, access::How};
use crate::{App, problem::Problem, select::Filter, text};

#[derive(Debug, Clone)]
pub struct SearchFilesRequest {
    pub archive: PathBuf,
    pub access: Access,
    pub filter: Filter,
    pub text: String,
    /// `text` is a regular expression.
    pub regex: bool,
    pub ignore_case: bool,
    /// Search the paths instead of the content.
    pub names: bool,
    /// This many lines before and after each hit.
    pub context: usize,
    /// Stop after this many hits.
    pub limit: usize,
}

impl Default for SearchFilesRequest {
    fn default() -> Self {
        SearchFilesRequest {
            archive: PathBuf::new(),
            access: Access::default(),
            filter: Filter::default(),
            text: String::new(),
            regex: false,
            ignore_case: false,
            names: false,
            context: 0,
            limit: 200,
        }
    }
}

/// A line, or a path when searching names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Hit {
    pub entry: String,
    /// Counted from 1; `None` when searching names.
    pub line: Option<u64>,
    pub text: String,
    /// Bytes of `text` that match.
    pub start: usize,
    pub end: usize,
    pub before: Vec<String>,
    pub after: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    /// There may be more hits than these.
    pub truncated: bool,
    /// Files that were searched.
    pub files: u64,
    pub bytes: u64,
    /// Files that are too large or do not contain text.
    pub skipped: u64,
    /// The first of them, with the reason.
    pub skipped_files: Vec<(String, Skipped)>,
    pub failures: Vec<Problem>,
}

/// Why a file was not searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skipped {
    TooLarge,
    NoText,
}

impl SearchResult {
    fn skip(&mut self, entry: &Entry, why: Skipped) {
        /// Nobody reads more names than this.
        const NAMED: usize = 100;
        self.skipped += 1;
        if self.skipped_files.len() < NAMED {
            self.skipped_files.push((entry.path.clone(), why));
        }
    }
}

impl Work for SearchResult {
    fn files(&self) -> u64 {
        self.files
    }

    fn bytes(&self) -> u64 {
        self.bytes
    }

    fn failures(&self) -> &[Problem] {
        &self.failures
    }
}

/// Text files larger than this are rare, and each has to fit into memory.
const MAX_FILE: u64 = 64 << 20;
/// Longer lines, such as those of minified scripts, are cut around the hit.
const MAX_LINE: usize = 400;

impl App {
    /// Search an archive without extracting it.
    pub fn search(&self, request: &SearchFilesRequest, control: &Control) -> Report<SearchResult> {
        let run = Run::new(self, control);
        let archive = std::slice::from_ref(&request.archive);
        run.each(archive, |path| run.search(request, path))
    }
}

fn pattern(request: &SearchFilesRequest) -> Result<Regex> {
    if request.text.is_empty() {
        return Err(Error::invalid_argument("there is nothing to search for"));
    }
    let text = if request.regex {
        request.text.clone()
    } else {
        regex::escape(&request.text)
    };
    RegexBuilder::new(&text)
        .case_insensitive(request.ignore_case)
        .size_limit(4 << 20)
        .build()
        .map_err(|e| {
            // The library draws the position over several lines.
            let text = e.to_string();
            let reason = text.lines().last().unwrap_or(&text).trim();
            let reason = reason.strip_prefix("error: ").unwrap_or(reason);
            Error::invalid_argument(format!("invalid regular expression: {reason}"))
        })
}

impl Run<'_> {
    fn search(&self, request: &SearchFilesRequest, path: &Path) -> Result<SearchResult, Stop> {
        let pattern = pattern(request)?;
        let mut opened = self.open(&request.access, path, How::default(), &self.opening())?;
        let selection = request.filter.select(&opened.archive)?;
        let mut result = SearchResult::default();
        if request.names {
            for entry in opened.archive.entries() {
                if !selection.contains(entry.index) {
                    continue;
                }
                result.files += 1;
                if let Some(found) = pattern.find(&entry.path) {
                    if result.hits.len() == request.limit {
                        result.truncated = true;
                        break;
                    }
                    result.hits.push(Hit {
                        entry: entry.path.clone(),
                        text: entry.path.clone(),
                        start: found.start(),
                        end: found.end(),
                        ..Hit::default()
                    });
                }
            }
            return Ok(result);
        }

        let selection = self.unlock(&mut opened, &request.access, selection)?;
        let entries = opened.archive.entries().iter();
        let files = entries.filter(|e| e.is_file() && selection.contains(e.index));
        let (small, large): (Vec<&Entry>, Vec<&Entry>) =
            files.partition(|e| e.size.is_none_or(|s| s <= MAX_FILE));
        for entry in large {
            result.skip(entry, Skipped::TooLarge);
        }
        let readable: Selection = small.iter().map(|e| e.index).collect();
        let ctx = self.step(1.0);
        ctx.set_totals(opened.archive.unpacked_size(&readable), None);
        let locale = &self.app.locale;
        opened.archive.read_entries(
            &readable,
            &ctx,
            &mut |entry: &Entry, data: &mut dyn Read| {
                ctx.start_entry(&entry.path);
                let mut content = Vec::new();
                let read = data.take(MAX_FILE + 1).read_to_end(&mut content);
                ctx.advance(content.len() as u64);
                if let Err(e) = read {
                    let e = Error::from(e).with_entry(&entry.path);
                    if e.is_fatal() {
                        return Err(e);
                    }
                    ctx.finish_entry(&entry.path, Err(&e));
                    result.failures.push(Problem::from(e));
                    return Ok(Flow::Continue);
                }
                ctx.finish_entry(&entry.path, Ok(()));
                if content.len() as u64 > MAX_FILE {
                    result.skip(entry, Skipped::TooLarge);
                    return Ok(Flow::Continue);
                }
                let Some(text) = text::decode(&content, locale.as_deref()) else {
                    result.skip(entry, Skipped::NoText);
                    return Ok(Flow::Continue);
                };
                result.files += 1;
                result.bytes += content.len() as u64;
                let room = request.limit - result.hits.len();
                let mut hits =
                    search_text(&entry.path, &text.text, &pattern, request.context, room + 1);
                if hits.len() > room {
                    hits.truncate(room);
                    result.truncated = true;
                }
                result.hits.append(&mut hits);
                Ok(if result.truncated {
                    Flow::Stop
                } else {
                    Flow::Continue
                })
            },
        )?;
        self.remember_password(&opened);
        Ok(result)
    }
}

/// At most `limit` lines of a file.
fn search_text(entry: &str, text: &str, pattern: &Regex, context: usize, limit: usize) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    let mut before: VecDeque<&str> = VecDeque::new();
    for (number, line) in (1..).zip(text.lines()) {
        // The last hits may still wait for the lines after them.
        let mut waiting = false;
        for hit in hits.iter_mut().rev().take(context) {
            if hit.line.is_some_and(|l| number - l <= context as u64) {
                hit.after.push(cut(line, 0, 0).0);
                waiting = true;
            }
        }
        if hits.len() == limit {
            if waiting {
                continue;
            }
            break;
        }
        if let Some(found) = pattern.find(line) {
            let (text, start) = cut(line, found.start(), found.end());
            hits.push(Hit {
                entry: entry.to_owned(),
                line: Some(number),
                end: (start + found.len()).min(text.len()),
                start,
                text,
                before: before.iter().map(|l| cut(l, 0, 0).0).collect(),
                after: Vec::new(),
            });
        }
        if context > 0 {
            if before.len() == context {
                before.pop_front();
            }
            before.push_back(line);
        }
    }
    hits
}

/// The part of a line around a match, and where the match starts in it.
fn cut(line: &str, start: usize, end: usize) -> (String, usize) {
    if line.len() <= MAX_LINE {
        return (line.to_owned(), start);
    }
    let room = MAX_LINE.saturating_sub(end - start) / 2;
    let from = line.floor_char_boundary(start.saturating_sub(room));
    let to = line.ceil_char_boundary((from + MAX_LINE).min(line.len()));
    let mut text = String::new();
    if from > 0 {
        text.push('…');
    }
    let shift = text.len();
    text.push_str(&line[from..to]);
    if to < line.len() {
        text.push('…');
    }
    (text, start - from + shift)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_come_with_their_neighbours() {
        let text = "one\r\ntwo\nthree two\nfour\nfive\nsix two";
        let pattern = Regex::new("two").unwrap();
        let hits = search_text("a", text, &pattern, 1, 10);
        let lines: Vec<_> = hits.iter().map(|h| h.line.unwrap()).collect();
        assert_eq!(lines, [2, 3, 6]);
        assert_eq!(hits[0].before, ["one"]);
        assert_eq!(hits[0].after, ["three two"]);
        assert_eq!((hits[1].start, hits[1].end), (6, 9));
        assert_eq!(
            (&hits[1].before[..], &hits[1].after[..]),
            (&["two".to_owned()][..], &["four".to_owned()][..])
        );
        assert!(hits[2].after.is_empty());
        assert_eq!(search_text("a", text, &pattern, 0, 2).len(), 2);
    }

    #[test]
    fn long_lines_are_cut_around_the_hit() {
        let line = format!("{}needle{}", "가나다".repeat(500), "라마바".repeat(500));
        let pattern = Regex::new("needle").unwrap();
        let hit = &search_text("a", &line, &pattern, 0, 10)[0];
        assert!(hit.text.len() < MAX_LINE + 20);
        assert_eq!(&hit.text[hit.start..hit.end], "needle");
        assert!(hit.text.starts_with('…') && hit.text.ends_with('…'));
    }
}
