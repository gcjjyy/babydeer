//! Talking to a person at a terminal, or to nobody in particular.

use std::{
    env,
    io::{self, IsTerminal, Write},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use babydeer_app::{i18n::Texts, text};
use babydeer_core::{CancelToken, ErrorCode, Password};
use terminal_size::{Height, Width, terminal_size_of};
use zeroize::Zeroizing;

use crate::{
    keys::{Key, Keys, latin},
    outcome::Notice,
    text::{cut, pad_right, visible, width, wrap},
};

/// When to do something that only makes sense for people. `Auto` means at a
/// terminal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum When {
    #[default]
    Auto,
    Always,
    Never,
}

impl When {
    fn decide(self, auto: bool) -> bool {
        match self {
            When::Auto => auto,
            When::Always => true,
            When::Never => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Bold,
    Dim,
    Red,
    Green,
    Yellow,
}

/// One of the two output streams.
#[derive(Debug, Clone, Copy)]
pub struct Stream {
    pub terminal: bool,
    color: bool,
}

impl Stream {
    fn new(terminal: bool, color: When) -> Self {
        // https://no-color.org
        let wanted = || {
            env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
                && env::var_os("TERM").is_none_or(|t| t != "dumb")
                && ansi()
        };
        Stream {
            terminal,
            color: color.decide(terminal && wanted()),
        }
    }

    pub fn paint(self, style: Style, text: &str) -> String {
        let code = match style {
            Style::Bold => "1",
            Style::Dim => "2",
            Style::Red => "31",
            Style::Green => "32",
            Style::Yellow => "33",
        };
        if self.color && !text.is_empty() {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }
}

/// Width of a terminal, or something sensible if it does not tell.
#[cfg(unix)]
fn columns_of(stream: impl std::os::fd::AsFd) -> usize {
    terminal_size_of(stream).map_or(80, |(Width(columns), _)| columns.into())
}

#[cfg(windows)]
fn columns_of(stream: impl std::os::windows::io::AsHandle) -> usize {
    terminal_size_of(stream).map_or(80, |(Width(columns), _)| columns.into())
}

/// Whether escape sequences work. Older versions of Windows need to be asked.
fn ansi() -> bool {
    #[cfg(windows)]
    return crossterm::ansi_support::supports_ansi();
    #[cfg(not(windows))]
    true
}

/// Everything the program prints goes through here.
#[derive(Debug)]
pub struct Ui {
    pub texts: Texts,
    pub out: Stream,
    pub err: Stream,
    /// Leave out everything that nobody has asked for.
    pub quiet: bool,
    pub status: StatusLine,
}

impl Ui {
    pub fn new(texts: Texts, color: When, quiet: bool) -> Self {
        Ui {
            texts,
            out: Stream::new(io::stdout().is_terminal(), color),
            err: Stream::new(io::stderr().is_terminal(), color),
            quiet,
            status: StatusLine::default(),
        }
    }

    /// Columns of the terminal the results go to, if it is one.
    pub fn columns(&self) -> Option<usize> {
        self.out.terminal.then(|| columns_of(io::stdout()))
    }

    /// Print a line of the result.
    pub fn line(&self, line: &str) -> io::Result<()> {
        self.status.clear();
        writeln!(io::stdout().lock(), "{line}")
    }

    /// Print many lines at once.
    pub fn lines<S: AsRef<str>>(&self, lines: impl IntoIterator<Item = S>) -> io::Result<()> {
        self.status.clear();
        let mut out = io::BufWriter::new(io::stdout().lock());
        for line in lines {
            writeln!(out, "{}", line.as_ref())?;
        }
        out.flush()
    }

    /// Tell what was done, unless only errors are wanted.
    pub fn done(&self, line: &str) -> io::Result<()> {
        if self.quiet { Ok(()) } else { self.line(line) }
    }

    /// Print to standard error. If even that does not work, there is nobody to
    /// tell.
    pub fn note(&self, line: &str) {
        self.status.clear();
        let _ = writeln!(io::stderr().lock(), "{line}");
    }

    pub fn error(&self, notice: &Notice) {
        let program = self.err.paint(Style::Bold, "babydeer:");
        self.note(&format!("{program} {}", self.explain(notice, Style::Red)));
        if let Some(hint) = notice.hint_in(&self.texts) {
            let columns = columns_of(io::stderr());
            for line in wrap(&visible(&hint), columns.saturating_sub(9).min(100)) {
                self.note(&format!("         {line}"));
            }
        }
    }

    /// A file that could not be processed; the job went on.
    pub fn failure(&self, notice: &Notice) {
        self.note(&format!("  {}", self.explain(notice, Style::Red)));
    }

    /// Several of them, but not thousands.
    pub fn failures(&self, notices: &[Notice]) {
        const SHOWN: usize = 50;
        for notice in notices.iter().take(SHOWN) {
            self.failure(notice);
        }
        if let Some(more) = notices.len().checked_sub(SHOWN).filter(|n| *n > 0) {
            self.note(&format!(
                "  {}",
                text!(self.texts, "cli.more", count = more as u64)
            ));
        }
    }

    /// "24 files"
    pub fn files(&self, count: u64) -> String {
        text!(self.texts, "common.files", count = count)
    }

    pub fn folders(&self, count: u64) -> String {
        text!(self.texts, "common.folders", count = count)
    }

    /// The size of files, and what is left of it in an archive.
    pub fn sizes(&self, size: u64, packed: Option<u64>) -> String {
        let texts = &self.texts;
        let Some(packed) = packed.filter(|_| size > 0) else {
            return texts.size(size);
        };
        let percent = (packed as f64 * 100.0 / size as f64).round() as u64;
        let (size, packed) = (texts.size(size), texts.size(packed));
        if percent > 100 {
            // Only true for a few small files, where it does not matter.
            return text!(texts, "cli.packed", size = size, packed = packed);
        }
        text!(
            texts,
            "cli.packedTo",
            size = size,
            packed = packed,
            percent = percent
        )
    }

    pub fn warnings(&self, notices: &[Notice]) {
        const SHOWN: usize = 20;
        if self.quiet {
            return;
        }
        let word = text!(self.texts, "cli.warning");
        let word = self.err.paint(Style::Yellow, &word);
        for notice in notices.iter().take(SHOWN) {
            self.note(&format!("{word} {}", self.explain(notice, Style::Yellow)));
        }
        if let Some(more) = notices.len().checked_sub(SHOWN).filter(|n| *n > 0) {
            self.note(&format!(
                "{word} {}",
                text!(self.texts, "cli.more", count = more as u64)
            ));
        }
    }

    /// `<file>: <what is wrong>`
    fn explain(&self, notice: &Notice, style: Style) -> String {
        let mut line = String::new();
        for place in [&notice.path, &notice.entry].into_iter().flatten() {
            line.push_str(&visible(place));
            line.push_str(": ");
        }
        line.push_str(&self.err.paint(style, &visible(&self.sentence(notice))));
        line
    }

    /// What is wrong, in the language of the user.
    pub fn sentence(&self, notice: &Notice) -> String {
        /// Here the general text says everything.
        const COMPLETE: [ErrorCode; 8] = [
            ErrorCode::PermissionDenied,
            ErrorCode::DiskFull,
            ErrorCode::FileTooLarge,
            ErrorCode::PasswordRequired,
            ErrorCode::WrongPassword,
            ErrorCode::Cancelled,
            ErrorCode::ChecksumMismatch,
            ErrorCode::PartialFailure,
        ];
        /// The message is always the same.
        const SAME: [ErrorCode; 4] = [
            ErrorCode::AlreadyExists,
            ErrorCode::UnknownFormat,
            ErrorCode::WebPage,
            ErrorCode::EmptyFile,
        ];
        let key = format!("errors.{}", notice.code);
        if notice.translated || !self.texts.has(&key) {
            return notice.message.clone();
        }
        let general = self.texts.text(&key, &[]);
        let is_error = ErrorCode::ALL.iter().any(|c| c.as_str() == notice.code);
        let english = self.texts.language().code == "en";
        match () {
            () if !is_error || COMPLETE.contains(&notice.error_code()) => general,
            () if notice.message.is_empty() || notice.by_system => general,
            () if english => notice.message.clone(),
            () if SAME.contains(&notice.error_code()) => general,
            () => format!("{general} ({})", notice.message),
        }
    }

    /// Ask a question with one key as the answer. `keys` are lower-case letters.
    /// Returns `None` for Ctrl+C.
    pub fn ask_key(
        &self,
        prompt: &str,
        cancel: &CancelToken,
        mut accept: impl FnMut(char) -> bool,
        default: Option<char>,
    ) -> io::Result<Option<char>> {
        self.status.hold(|| {
            eprint!("{prompt} ");
            io::stderr().flush()?;
            let keys = Keys::new(cancel)?;
            let answer = loop {
                match keys.next()? {
                    None => break None,
                    Some(Key::Enter) if default.is_some() => break default,
                    Some(Key::Char(c)) if accept(latin(c)) => break Some(latin(c)),
                    Some(_) => {}
                }
            };
            drop(keys);
            eprintln!("{}", answer.map(String::from).unwrap_or_default());
            Ok(answer)
        })
    }

    /// `false` for no answer as well.
    pub fn confirm(&self, question: &str, cancel: &CancelToken) -> io::Result<bool> {
        let prompt = format!("{question} [y/n]");
        let answer = self.ask_key(
            &prompt,
            cancel,
            |c| "yn".contains(c.to_ascii_lowercase()),
            None,
        )?;
        Ok(answer.is_some_and(|c| c.eq_ignore_ascii_case(&'y')))
    }

    /// Ask for a password without showing it. `None` for Ctrl+C.
    pub fn ask_password(&self, prompt: &str, cancel: &CancelToken) -> io::Result<Option<Password>> {
        self.status.hold(|| {
            eprint!("{prompt} ");
            io::stderr().flush()?;
            let keys = Keys::new(cancel)?;
            // A text that has to move while it grows leaves copies in memory.
            let mut typed = Zeroizing::new(String::with_capacity(1024));
            let answer = loop {
                match keys.next()? {
                    None => break None,
                    Some(Key::Enter) => break Some(Password::new(std::mem::take(&mut *typed))),
                    Some(Key::Char(c)) => typed.push(c),
                    Some(Key::Backspace) => {
                        typed.pop();
                    }
                    Some(_) => {}
                }
            };
            drop(keys);
            eprintln!();
            Ok(answer)
        })
    }

    /// Let the user pick one of several lines with the arrow keys or by typing
    /// its number. With `marks`, the space bar marks any number of lines.
    /// Returns `None` for Ctrl+C.
    pub fn pick(
        &self,
        lines: &[String],
        start: usize,
        marks: Option<&mut Vec<bool>>,
        cancel: &CancelToken,
    ) -> io::Result<Option<usize>> {
        let (columns, height) = match terminal_size_of(io::stderr()) {
            Some((Width(w), Height(h))) => (usize::from(w), usize::from(h)),
            None => (80, 24),
        };
        let mut menu = Menu {
            lines,
            marks,
            selected: start.min(lines.len().saturating_sub(1)),
            top: 0,
            // Drawing works only while all of it is on the screen.
            rows: lines.len().min(height.saturating_sub(3).max(1)),
            columns: columns.saturating_sub(1),
            number: String::new(),
        };
        if lines.is_empty() {
            return Ok(Some(0));
        }
        self.status.hold(|| {
            let mut err = io::stderr().lock();
            let keys = Keys::new(cancel)?;
            write!(err, "{}", menu.draw(self.err))?;
            err.flush()?;
            let answer = loop {
                match keys.next()? {
                    None => break None,
                    Some(Key::Enter) => break Some(menu.selected),
                    Some(key) => menu.press(key),
                }
                let picture = menu.draw(self.err);
                write!(err, "\x1b[{}A{picture}", menu.rows)?;
                err.flush()?;
            };
            // Only the answer stays.
            write!(err, "\x1b[{}A\r\x1b[J", menu.rows)?;
            err.flush()?;
            drop(keys);
            Ok(answer)
        })
    }
}

/// Lines to pick from, of which some may be out of sight.
struct Menu<'a> {
    lines: &'a [String],
    marks: Option<&'a mut Vec<bool>>,
    selected: usize,
    /// First line that is shown.
    top: usize,
    /// Number of lines that are shown.
    rows: usize,
    columns: usize,
    /// Digits typed so far.
    number: String,
}

impl Menu<'_> {
    fn press(&mut self, key: Key) {
        let last = self.lines.len() - 1;
        if !matches!(key, Key::Char(_)) {
            self.number.clear();
        }
        match key {
            Key::Up => self.selected = self.selected.checked_sub(1).unwrap_or(last),
            Key::Down => {
                self.selected = if self.selected < last {
                    self.selected + 1
                } else {
                    0
                }
            }
            Key::Home => self.selected = 0,
            Key::End => self.selected = last,
            Key::Char(' ') => {
                let marks = self.marks.as_mut();
                if let Some(mark) = marks.and_then(|m| m.get_mut(self.selected)) {
                    *mark = !*mark;
                }
            }
            Key::Char(c) if c.is_ascii_digit() => {
                self.number.push(c);
                let known = |n: &str| n.parse().ok().filter(|n| (1..=last + 1).contains(n));
                let typed = known(&self.number).or_else(|| {
                    // Not a longer number, so it is the beginning of another one.
                    self.number = c.to_string();
                    known(&self.number)
                });
                match typed {
                    Some(n) => self.selected = n - 1,
                    None => self.number.clear(),
                }
            }
            _ => {}
        }
    }

    fn draw(&mut self, stream: Stream) -> String {
        if self.selected < self.top {
            self.top = self.selected;
        } else if self.selected >= self.top + self.rows {
            self.top = self.selected + 1 - self.rows;
        }
        let digits = self.lines.len().to_string().len();
        let mut text = String::new();
        let visible = self.lines.iter().enumerate().skip(self.top).take(self.rows);
        for (row, (i, line)) in visible.enumerate() {
            let pointer = if i == self.selected { '>' } else { ' ' };
            let mark = match self.marks.as_ref().and_then(|m| m.get(i)) {
                Some(true) => "[x] ",
                Some(false) => "[ ] ",
                None => "",
            };
            // Tell that there is more in this direction.
            let more = match () {
                () if row == 0 && i > 0 => '^',
                () if row + 1 == self.rows && i + 1 < self.lines.len() => 'v',
                () => ' ',
            };
            let line = format!("{more}  {pointer} {:>digits$}  {mark}{line}", i + 1);
            let line = cut(&line, self.columns);
            let line = if i == self.selected {
                stream.paint(Style::Bold, &line)
            } else {
                line
            };
            text.push_str(&format!("\r\x1b[K{line}\r\n"));
        }
        text
    }
}

/// The line at the bottom that shows how far a job is.
#[derive(Debug, Default)]
pub struct StatusLine(Mutex<Status>);

#[derive(Debug, Default)]
struct Status {
    begun: Option<Instant>,
    drawn: Option<Instant>,
    visible: bool,
}

/// Jobs shorter than this do not need one.
const DELAY: Duration = Duration::from_millis(400);
const INTERVAL: Duration = Duration::from_millis(100);

impl StatusLine {
    fn state(&self) -> std::sync::MutexGuard<'_, Status> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Show the text for this many columns, unless it is too early for a new one.
    pub fn show(&self, compose: impl FnOnce(usize) -> String) {
        let mut state = self.state();
        let now = Instant::now();
        let begun = *state.begun.get_or_insert(now);
        let recent = state.drawn.is_some_and(|drawn| now - drawn < INTERVAL);
        if now - begun < DELAY || recent {
            return;
        }
        let columns = columns_of(io::stderr());
        // The last column stays free, because some terminals wrap otherwise.
        let room = columns.saturating_sub(1);
        let mut line = compose(room);
        // One write without anything being erased first does not flicker.
        line = if ansi() {
            format!("\r{line}\x1b[K")
        } else {
            format!("\r{}", pad_right(&line, room))
        };
        let _ = io::stderr().lock().write_all(line.as_bytes());
        state.drawn = Some(now);
        state.visible = true;
    }

    /// Take the line away before something else is printed.
    pub fn clear(&self) {
        self.state().clear();
    }

    /// Do something at the terminal while no progress may be shown.
    fn hold<T>(&self, work: impl FnOnce() -> T) -> T {
        let mut state = self.state();
        state.clear();
        work()
    }
}

impl Status {
    fn clear(&mut self) {
        if !std::mem::take(&mut self.visible) {
            return;
        }
        let erase = if ansi() {
            "\r\x1b[K".to_owned()
        } else {
            format!(
                "\r{}\r",
                " ".repeat(columns_of(io::stderr()).saturating_sub(1))
            )
        };
        let _ = io::stderr().lock().write_all(erase.as_bytes());
    }
}

/// Join the parts of a line that fit, most important first.
pub fn fit(parts: &[String], columns: usize) -> String {
    let mut line = String::new();
    for part in parts.iter().filter(|p| !p.is_empty()) {
        let space = if line.is_empty() { 0 } else { 2 };
        if width(&line) + space + width(part) > columns {
            break;
        }
        line.push_str(&" ".repeat(space));
        line.push_str(part);
    }
    line
}
