use std::{
    io::{self, BufRead, Read, Write},
    path::PathBuf,
    str::FromStr,
};

use babydeer_app::{
    Filter, OpenArchive, Problem,
    text::{Text, decode},
};
use babydeer_core::{
    Entry, Error, ErrorCode, Result as CoreResult,
    reader::{Flow, Selection},
};
use base64::Engine as _;
use clap::Args;
use schemars::JsonSchema;
use serde::Serialize;

use super::{
    Command,
    archive::{context, look_into},
};
use crate::{
    env::Env,
    options::{EntryList, OpenOptions, Size},
    outcome::{Failures, Notice, Outcome},
    text::visible_lines,
    ui::Ui,
};

#[derive(Debug, Clone, Args)]
pub struct Cat {
    /// The archive, or - for standard input
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,
    /// Paths, folders or patterns of the files to print
    #[arg(value_name = "ENTRY", required_unless_present = "entries_from")]
    pub entries: Vec<String>,
    #[command(flatten)]
    pub list: EntryList,
    /// Print at most this much of each file
    #[arg(long, value_name = "SIZE")]
    pub max_bytes: Option<Size>,
    /// Print only these lines, counted from 1: 1:20, 100: or :5
    #[arg(long, value_name = "A:B")]
    pub lines: Option<Lines>,
    #[command(flatten)]
    pub open: OpenOptions,
}

/// A range of lines, counted from 1, with both ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lines {
    first: u64,
    last: u64,
}

impl Lines {
    const ALL: Lines = Lines {
        first: 1,
        last: u64::MAX,
    };
}

impl FromStr for Lines {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let number = |part: &str, default: u64| match part {
            "" => Some(default),
            part => part.parse().ok().filter(|n| *n > 0),
        };
        let (first, last) = text.split_once([':', '-']).unwrap_or((text, text));
        let range = number(first, 1).zip(number(last, u64::MAX));
        match range.filter(|(first, last)| first <= last && !text.is_empty()) {
            Some((first, last)) => Ok(Lines { first, last }),
            None => Err("write the first and the last line, for example 1:20".to_owned()),
        }
    }
}

impl TryFrom<String> for Lines {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Contents {
    /// Files that could not be read.
    #[serde(flatten)]
    pub failed: Failures,
    pub files: Vec<Content>,
}

/// Either `text` or `base64` is present.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Content {
    pub entry: String,
    /// Of the whole file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// There is more than what follows.
    pub truncated: bool,
    /// Encoding of the file before it was turned into `text`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoding: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Data that is no text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base64: Option<String>,
}

/// Everything that is not written directly to the output has to fit into memory.
const MAX_IN_MEMORY: u64 = 64 << 20;

impl Cat {
    /// Hand the files to `print`, argument by argument as given, until it has
    /// enough. Returns the problems of single files.
    fn read(
        &self,
        env: &Env,
        opened: &mut OpenArchive,
        print: &mut dyn FnMut(&Entry, &mut dyn Read) -> CoreResult<Flow>,
    ) -> Result<Vec<Notice>, Notice> {
        let ctx = context(env);
        let archive = &mut opened.archive;
        // Find out about mistakes before printing anything.
        let mut wanted = Vec::new();
        let mut entries = self.entries.clone();
        entries.extend(self.list.read(env)?);
        for argument in &entries {
            let selection = Filter::entries([argument]).select(archive)?;
            let files = archive
                .entries()
                .iter()
                .filter(|e| selection.contains(e.index));
            let files: Vec<usize> = files.filter(|e| !e.is_dir()).map(|e| e.index).collect();
            wanted.push(files);
        }
        let links = archive.link_targets();
        let mut problems = Vec::new();
        let mut flow = Flow::Continue;
        for files in wanted {
            if flow == Flow::Stop {
                break;
            }
            let sources = files.iter().map(|i| links.get(i).copied().unwrap_or(*i));
            let selection: Selection = sources.collect();
            archive.read_entries(
                &selection,
                &ctx,
                &mut |entry: &Entry, data: &mut dyn Read| {
                    match print(entry, data) {
                        Ok(answer) => flow = answer,
                        Err(e) if e.is_fatal() => return Err(e),
                        Err(e) => problems.push(Problem::from(e.with_entry(&*entry.path))),
                    }
                    Ok(flow)
                },
            )?;
        }
        Ok(problems.iter().map(Notice::of_entry).collect())
    }

    fn max_bytes(&self) -> u64 {
        self.max_bytes.map_or(u64::MAX, |Size(bytes)| bytes)
    }

    /// The part of a text that is wanted, and whether there is more after it.
    fn part_of(&self, text: &str) -> (String, bool) {
        let Some(Lines { first, last }) = self.lines else {
            return (text.to_owned(), false);
        };
        let mut lines = text.split_inclusive('\n');
        let skip = usize::try_from(first - 1).unwrap_or(usize::MAX);
        let take = usize::try_from(last - first + 1).unwrap_or(usize::MAX);
        let part = lines.by_ref().skip(skip).take(take).collect();
        (part, lines.next().is_some())
    }

    fn content(&self, entry: &Entry, data: &mut dyn Read, room: u64) -> CoreResult<Content> {
        let limit = self.max_bytes().min(room);
        let (bytes, cut) = read_up_to(data, limit)?;
        if cut && self.max_bytes.is_none() {
            return Err(Error::new(
                ErrorCode::LimitExceeded,
                "the files are too large for a JSON document; extract them or use --max-bytes",
            ));
        }
        let mut content = Content {
            entry: entry.path.clone(),
            size: entry.size,
            text: None,
            encoding: None,
            base64: None,
            truncated: cut,
        };
        if let Some(found) = decode_part(&bytes, cut) {
            let (part, more) = self.part_of(&found.text);
            content.text = Some(part);
            content.encoding = Some(found.encoding);
            content.truncated |= more;
        } else if self.lines.is_some() {
            return Err(no_text());
        } else {
            content.base64 = Some(base64::prelude::BASE64_STANDARD.encode(&bytes));
        }
        Ok(content)
    }

    /// For people: the text, but nothing that could confuse the terminal, and whether
    /// something is missing that was asked for.
    fn show(&self, data: &mut dyn Read) -> CoreResult<(Vec<String>, bool)> {
        let limit = self.max_bytes().min(MAX_IN_MEMORY);
        let (bytes, cut) = read_up_to(data, limit)?;
        let found = decode_part(&bytes, cut).ok_or_else(no_text)?;
        let (part, goes_on) = self.part_of(&found.text);
        let is_missing = cut && !goes_on && limit < self.max_bytes();
        Ok((visible_lines(&part).collect(), is_missing))
    }

    /// For programs: the data as it is. The inner result is that of writing.
    fn copy(&self, data: &mut dyn Read, out: &mut dyn Write) -> CoreResult<io::Result<()>> {
        let mut data = io::BufReader::with_capacity(128 * 1024, data.take(self.max_bytes()));
        let Lines { first, last } = self.lines.unwrap_or(Lines::ALL);
        let mut line = 1;
        while line <= last {
            let buffer = data.fill_buf()?;
            if buffer.is_empty() {
                break;
            }
            // Up to the next end of a line, unless all lines are wanted.
            let all = self.lines.is_none();
            let end = memchr(buffer).filter(|_| !all).map(|i| i + 1);
            let part = end.unwrap_or(buffer.len());
            if line >= first
                && let Err(e) = out.write_all(&buffer[..part])
            {
                return Ok(Err(e));
            }
            line += u64::from(end.is_some());
            data.consume(part);
        }
        Ok(Ok(()))
    }
}

fn memchr(data: &[u8]) -> Option<usize> {
    data.iter().position(|b| *b == b'\n')
}

/// Not more than this, and whether there was more.
fn read_up_to(data: &mut dyn Read, limit: u64) -> CoreResult<(Vec<u8>, bool)> {
    let mut bytes = Vec::new();
    data.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    let cut = bytes.len() as u64 > limit;
    bytes.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    Ok((bytes, cut))
}

/// The end may be in the middle of a character. Old encodings of two bytes for a
/// character do not tell, but they make no sense then.
fn decode_part(bytes: &[u8], cut: bool) -> Option<Text> {
    let found = decode(bytes, None);
    let whole = |found: &Text| !found.text.ends_with(char::REPLACEMENT_CHARACTER);
    match bytes.split_last() {
        Some((_, shorter)) if cut && !found.as_ref().is_some_and(whole) => {
            decode(shorter, None).filter(whole).or(found)
        }
        _ => found,
    }
}

fn no_text() -> Error {
    Error::unsupported_operation("the file does not contain text")
}

fn cut_off(entry: &Entry) -> Notice {
    let message = "a terminal gets only the first 64 MB of a file";
    Notice {
        entry: Some(entry.path.clone()),
        ..Notice::with_code("cut_off", message.to_owned())
    }
}

/// Some files may be missing, but not all.
fn judge(printed: usize, problems: &[Notice]) -> Option<Notice> {
    let first = problems.first()?;
    if printed == 0 {
        let only = first.clone();
        return Some(if only.code == ErrorCode::UnsupportedOperation.as_str() {
            only.advise("cli.adviceNoText")
        } else {
            only
        });
    }
    let message = format!("{} files could not be read", problems.len());
    Some(Notice::new(ErrorCode::PartialFailure, message))
}

impl Command for Cat {
    type Output = Contents;

    fn run(&self, env: &Env) -> Outcome<Contents> {
        let mut outcome = look_into(env, &self.archive, &self.open, |opened, _| {
            let mut files = Vec::new();
            let mut room = MAX_IN_MEMORY;
            let failures = self.read(env, opened, &mut |entry, data| {
                let content = self.content(entry, data, room)?;
                let size = [&content.text, &content.base64]
                    .into_iter()
                    .flatten()
                    .map(String::len);
                room = room.saturating_sub(size.sum::<usize>() as u64);
                files.push(content);
                Ok(Flow::Continue)
            })?;
            Ok(Contents {
                failed: failures.into(),
                files,
            })
        });
        if let Some(data) = &outcome.data {
            outcome.error = judge(data.files.len(), &data.failed.failures);
        }
        outcome
    }

    fn print(&self, _: &Contents, _: &Ui) -> io::Result<()> {
        // Large files are not collected first, see below.
        Ok(())
    }

    fn converse(&self, env: &Env, ui: &Ui) -> Option<io::Result<Outcome<()>>> {
        let mut printed = 0;
        let mut written = Ok(());
        let mut too_long = Vec::new();
        let mut outcome = look_into(env, &self.archive, &self.open, |opened, _| {
            let mut out = io::stdout().lock();
            let problems = self.read(env, opened, &mut |entry, data| {
                written = if ui.out.terminal {
                    let (lines, is_missing) = self.show(data)?;
                    if is_missing {
                        too_long.push(cut_off(entry));
                    }
                    ui.lines(lines)
                } else {
                    self.copy(data, &mut out)?
                };
                printed += 1;
                Ok(if written.is_ok() {
                    Flow::Continue
                } else {
                    Flow::Stop
                })
            })?;
            Ok(problems)
        });
        if let Err(e) = written {
            return Some(Err(e));
        }
        if let Some(problems) = &outcome.data {
            // The only one is the error as well.
            if printed > 0 || problems.len() > 1 {
                ui.failures(problems);
            }
            outcome.error = judge(printed, problems);
        }
        Some(Ok(outcome.map(drop).with_warnings(too_long)))
    }
}

#[cfg(test)]
mod tests {
    use super::Lines;

    #[test]
    fn ranges_of_lines() {
        let range = |text: &str| text.parse::<Lines>().ok().map(|l| (l.first, l.last));
        assert_eq!(range("2:5"), Some((2, 5)));
        assert_eq!(range("7"), Some((7, 7)));
        assert_eq!(range("3:"), Some((3, u64::MAX)));
        assert_eq!(range(":4"), Some((1, 4)));
        for wrong in ["", "0:3", "5:2", "a:b", "1:2:3"] {
            assert_eq!(range(wrong), None, "{wrong}");
        }
    }
}
