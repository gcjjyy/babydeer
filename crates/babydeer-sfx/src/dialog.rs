//! The window: a page with the folder, one with the progress, and one that says that
//! everything is there.
//!
//! The archive is extracted by another thread. The dialog looks at what it has to say,
//! and what it wants to know, several times a second.

mod template;

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc},
    thread::{self, JoinHandle},
};

use babydeer_core::{
    CancelToken, Ctx, Error, ErrorCode, Observer, Password, Progress, Result,
    extract::{Conflict, ConflictResolver, Resolution},
    password::{PasswordProvider, PasswordRequest, Passwords},
    time::{Timestamp, to_filetime},
};
use tempfile::TempDir;

use crate::{
    Exit,
    arguments::Arguments,
    explain,
    package::{Order, Outcome, Package},
    place, start,
    system::{self, Dialog, Event, Icon, Question as Message, ask},
    texts::{Texts, size},
};
use template::{Control, Kind, area, lines, template};

const OK: u16 = 1;
const CANCEL: u16 = Dialog::CANCEL;
const PICTURE: u16 = 10;
const MESSAGE: u16 = 11;
const FOLDER_LABEL: u16 = 12;
const FOLDER: u16 = 13;
const BROWSE: u16 = 14;
const FILE: u16 = 15;
const BAR: u16 = 16;
const PASSWORD: u16 = 17;

const WIDTH: i16 = 260;
/// Beyond this a message gets a scroll bar.
const MOST_LINES: i16 = 14;
/// How often a wrong password may be corrected.
const ATTEMPTS: u32 = 3;
/// Failures that are listed one by one.
const LISTED: usize = 8;

/// Show the window. `package` is an error if the program cannot be used at all.
pub fn run(package: Result<Package>, arguments: Arguments, texts: Texts) -> Exit {
    let prepared = package.and_then(|package| {
        let folder = match &arguments.folder {
            Some(folder) => std::path::absolute(folder)?,
            None => package.suggested_folder(system::known_folder)?,
        };
        Ok((package, folder))
    });
    let (package, folder) = match prepared {
        Ok(prepared) => prepared,
        Err(e) => {
            let message = Message {
                title: "Baby Deer",
                heading: texts.get("failed"),
                text: &explain(&texts, &e),
                icon: Icon::Error,
                buttons: &[(1, texts.get("close"))],
                ..Message::default()
            };
            ask(None, &message);
            return Exit::Failed;
        }
    };
    let mut window = Window {
        title: package.title(),
        page: Page::Start,
        exit: Exit::Cancelled,
        after: None,
        suggested: arguments.folder.is_none().then(|| folder.clone()),
        folder,
        package,
        arguments,
        texts,
    };
    let template = window.template();
    system::show_dialog(None, &template, &mut |dialog, event| {
        window.on_event(dialog, event);
    });
    if let Some(after) = window.after.take() {
        after();
    }
    window.exit
}

struct Window {
    package: Package,
    arguments: Arguments,
    texts: Texts,
    title: String,
    page: Page,
    folder: PathBuf,
    /// The folder nobody has changed.
    suggested: Option<PathBuf>,
    exit: Exit,
    /// What is to be done when the window is gone.
    after: Option<Box<dyn FnOnce()>>,
}

enum Page {
    Start,
    Extracting(Job),
    Done,
}

/// Extracting in the background.
struct Job {
    thread: JoinHandle<Result<Outcome>>,
    /// The folder is deleted unless something gets started.
    temporary: bool,
    cancel: CancelToken,
    shared: Arc<Shared>,
}

impl Window {
    fn template(&self) -> Vec<u32> {
        let own = self.package.config.message.as_str();
        let message = match own {
            "" => self.texts.get("message"),
            own => own,
        };
        let message = message.replace("\r\n", "\n").replace('\n', "\r\n");
        let needed = lines(&message, WIDTH - 48);
        let height = needed.clamp(3, MOST_LINES) * 9;
        let is_long = needed > MOST_LINES;
        let below = 10 + height + 6;
        let buttons = below + 36;
        let control = |id, kind, area, text| Control {
            kind,
            id,
            area,
            text,
        };
        let text = |key| self.texts.get(key);
        let kind = if is_long { Kind::LongText } else { Kind::Text };
        let controls = [
            control(PICTURE, Kind::Icon, area(10, 10, 21, 20), ""),
            control(MESSAGE, kind, area(38, 10, WIDTH - 48, height), &message),
            control(FILE, Kind::Path, area(10, below, WIDTH - 20, 9), ""),
            control(
                BAR,
                Kind::Progress,
                area(10, below + 12, WIDTH - 20, 10),
                "",
            ),
            // A label belongs to what comes next, so that it is read out as its name.
            control(
                FOLDER_LABEL,
                Kind::Text,
                area(10, below, WIDTH - 20, 9),
                text("folder"),
            ),
            control(FOLDER, Kind::Edit, area(10, below + 10, WIDTH - 84, 14), ""),
            control(
                BROWSE,
                Kind::Button,
                area(WIDTH - 70, below + 10, 60, 14),
                text("browse"),
            ),
            control(
                OK,
                Kind::DefaultButton,
                area(WIDTH - 134, buttons, 60, 14),
                text("extract"),
            ),
            control(
                CANCEL,
                Kind::Button,
                area(WIDTH - 70, buttons, 60, 14),
                text("cancel"),
            ),
        ];
        let (font, points) = system::message_font();
        template(
            &self.title,
            (WIDTH, buttons + 22),
            (&font, points),
            &controls,
        )
    }

    fn on_event(&mut self, dialog: Dialog, event: Event) {
        match event {
            Event::Opened => {
                dialog.set_icon(PICTURE);
                dialog.set_path(FOLDER, &self.folder);
                self.show_page(dialog);
                dialog.focus(FOLDER);
                dialog.to_front();
                dialog.tick(50);
                if self.arguments.start {
                    self.start(dialog);
                }
            }
            Event::Pressed(BROWSE) => {
                let start = PathBuf::from(dialog.text(FOLDER));
                let title = self.texts.get("chooseFolder");
                if let Some(folder) = system::choose_folder(dialog, title, &start) {
                    dialog.set_path(FOLDER, &folder);
                    dialog.focus(OK);
                }
            }
            Event::Pressed(OK) => match self.page {
                Page::Start => self.start(dialog),
                Page::Extracting(_) => {}
                Page::Done => {
                    open_folder(&self.folder);
                    dialog.close();
                }
            },
            Event::Pressed(CANCEL) => match &self.page {
                Page::Start | Page::Done => dialog.close(),
                // It ends as soon as the thread has noticed.
                Page::Extracting(job) => {
                    job.cancel.cancel();
                    dialog.enable(CANCEL, false);
                }
            },
            Event::Pressed(_) => {}
            Event::Tick => self.look_at_job(dialog),
        }
    }

    fn show_page(&self, dialog: Dialog) {
        let is_start = matches!(self.page, Page::Start);
        let is_working = matches!(self.page, Page::Extracting(_));
        let is_done = matches!(self.page, Page::Done);
        for id in [FOLDER_LABEL, FOLDER, BROWSE] {
            dialog.show(id, is_start);
        }
        for id in [FILE, BAR] {
            dialog.show(id, is_working);
        }
        dialog.show(OK, !is_working);
        let (ok, cancel) = match is_done {
            true => ("openFolder", "close"),
            false => ("extract", "cancel"),
        };
        dialog.set_text(OK, self.texts.get(ok));
        dialog.set_text(CANCEL, self.texts.get(cancel));
        dialog.enable(CANCEL, true);
        let main = if is_working { CANCEL } else { OK };
        dialog.set_default(main);
        dialog.focus(main);
    }

    fn start(&mut self, dialog: Dialog) {
        let folder = PathBuf::from(dialog.text(FOLDER));
        if folder.as_os_str().is_empty() {
            self.complain(dialog, self.texts.get("folderMissing"), "", Icon::Warning);
            dialog.focus(FOLDER);
            return;
        }
        // Without a drive it is meant from where the program is.
        let base = self.package.program().parent().unwrap_or(Path::new(""));
        self.folder = base.join(folder);
        let run = !self.arguments.no_run;
        let is_suggested = self.suggested.as_ref() == Some(&self.folder);
        let cancel = CancelToken::new();
        let shared = Arc::new(Shared {
            cancel: cancel.clone(),
            always: Mutex::new(self.arguments.replace.then_some(Resolution::Overwrite)),
            ..Shared::default()
        });
        let passwords = Passwords::new(self.arguments.password.clone())
            .with_provider(Arc::clone(&shared) as Arc<dyn PasswordProvider>);
        let order = Order {
            folder: self.folder.clone(),
            temporary: run && is_suggested && self.package.is_temporary(),
            passwords: Arc::new(passwords),
            resolver: Arc::clone(&shared) as Arc<dyn ConflictResolver>,
            run,
        };
        let ctx = Ctx::builder()
            .cancel(cancel.clone())
            .observer(Arc::clone(&shared) as Arc<dyn Observer>)
            .build();
        let package = self.package.clone();
        let temporary = order.temporary;
        self.page = Page::Extracting(Job {
            temporary,
            thread: thread::spawn(move || package.extract(&order, &ctx)),
            cancel,
            shared,
        });
        dialog.set_text(MESSAGE, self.texts.get("preparing"));
        dialog.set_text(FILE, "");
        dialog.set_progress(BAR, 0);
        self.show_page(dialog);
    }

    fn look_at_job(&mut self, dialog: Dialog) {
        let Page::Extracting(job) = &self.page else {
            return;
        };
        if let Some((question, reply)) = lock(&job.shared.question).take() {
            // The thread has given up if nobody listens.
            let _ = reply.send(self.answer(dialog, question));
        }
        let progress = lock(&job.shared.progress).clone();
        if let Some(fraction) = progress.fraction() {
            let percent = (fraction * 100.0) as u32;
            dialog.set_progress(BAR, percent);
            let percent = percent.to_string();
            let text = self.texts.fill("extracting", &[("percent", &percent)]);
            dialog.set_text(MESSAGE, &text);
        }
        if let Some(file) = &progress.current {
            dialog.set_text(FILE, &file.replace('/', "\\"));
        }
        if !job.thread.is_finished() {
            return;
        }
        if let Page::Extracting(job) = std::mem::replace(&mut self.page, Page::Start) {
            let result = job.thread.join();
            let result = result.unwrap_or_else(|_| Err(Error::internal("extracting has crashed")));
            let given_up = *lock(&job.shared.given_up);
            let error = match result {
                Ok(outcome) => match outcome.report.stopped_by {
                    Some(e) => e,
                    None => return self.finished(dialog, outcome),
                },
                Err(e) => e,
            };
            let error = match given_up {
                true => Error::cancelled(),
                false => error,
            };
            self.failed(dialog, &error, job.temporary);
            if self.arguments.start {
                dialog.close();
            }
        }
    }

    /// Nothing was extracted, or not everything. Let the user try again.
    fn failed(&mut self, dialog: Dialog, error: &Error, temporary: bool) {
        self.show_page(dialog);
        self.exit = match error.code() {
            ErrorCode::Cancelled => Exit::Cancelled,
            _ => Exit::Failed,
        };
        dialog.set_text(MESSAGE, self.not_done(temporary));
        match error.code() {
            ErrorCode::Cancelled => {}
            ErrorCode::PermissionDenied if !self.arguments.start => {
                self.offer_administrator(dialog);
            }
            _ => {
                let text = explain(&self.texts, error);
                let text = match error.entry().filter(|name| !text.contains(name)) {
                    Some(name) => format!("{text}\n\n{name}"),
                    None => text,
                };
                self.complain(dialog, self.texts.get("failed"), &text, Icon::Error);
            }
        }
    }

    /// What the window says if not everything is there.
    fn not_done(&self, temporary: bool) -> &'static str {
        self.texts.get(match self.exit {
            Exit::Cancelled if temporary => "error_cancelled",
            Exit::Cancelled => "cancelled",
            _ => "failed",
        })
    }

    fn offer_administrator(&mut self, dialog: Dialog) {
        let folder = self.folder.display().to_string();
        let text = self
            .texts
            .fill("needsAdministratorDetail", &[("folder", &folder)]);
        let message = Message {
            title: &self.title,
            heading: self.texts.get("needsAdministrator"),
            text: &text,
            icon: Icon::Shield,
            buttons: &[
                (10, self.texts.get("asAdministrator")),
                (11, self.texts.get("otherFolder")),
            ],
            links: true,
            ..Message::default()
        };
        if ask(Some(dialog), &message).0 != Some(10) {
            dialog.focus(FOLDER);
            return;
        }
        let program = self.package.program();
        let mut arguments = format!("/start {}", quoted(&format!("/D={folder}")));
        for (is_set, option) in [
            (self.arguments.replace, " /Y"),
            (self.arguments.no_run, " /NORUN"),
        ] {
            if is_set {
                arguments.push_str(option);
            }
        }
        // It asks for a password again, since everybody can see command lines.
        let beside = program.parent().unwrap_or(Path::new(""));
        if let Ok(process) = system::start_elevated(program, &arguments, beside) {
            dialog.set_visible(false);
            let code = process.wait();
            let ends = [Exit::Done, Exit::Kept, Exit::Cancelled];
            self.exit = match ends.into_iter().find(|end| *end as i32 == code) {
                Some(Exit::Cancelled) => Exit::Cancelled,
                Some(_) => Exit::Done,
                None => Exit::Failed,
            };
            if self.exit == Exit::Done {
                self.page = Page::Done;
                dialog.set_text(MESSAGE, self.texts.get("done"));
            } else {
                dialog.set_text(MESSAGE, self.not_done(false));
            }
            self.show_page(dialog);
            dialog.set_visible(true);
            dialog.to_front();
            if self.exit == Exit::Done {
                // Only the files needed an administrator. What is started from here has the
                // rights and the settings of the user.
                let run = self
                    .package
                    .config
                    .run
                    .as_ref()
                    .filter(|_| code != Exit::Kept as i32);
                let run = run.and_then(|name| place::target(&self.folder, name));
                self.launch(dialog, run, None);
            }
        }
    }

    fn finished(&mut self, dialog: Dialog, outcome: Outcome) {
        let Outcome {
            report,
            run,
            temporary,
        } = outcome;
        self.folder.clone_from(&report.dest);
        self.page = Page::Done;
        let message = match report.skipped {
            0 => self.texts.get("done").to_owned(),
            skipped => self
                .texts
                .fill("doneExceptSkipped", &[("count", &skipped.to_string())]),
        };
        dialog.set_text(MESSAGE, &message);
        self.show_page(dialog);
        if !report.failures.is_empty() {
            self.exit = Exit::Failed;
            let mut text = String::new();
            for failure in report.failures.iter().take(LISTED) {
                let e = Error::new(failure.code, failure.message.clone());
                let e = e.with_entry(failure.path.clone());
                text += &format!("{}\n{}\n\n", failure.path, explain(&self.texts, &e));
            }
            if let more @ 1.. = report.failures.len().saturating_sub(LISTED) {
                let more = more.to_string();
                text += &self.texts.fill("more", &[("count", &more)]);
            }
            let heading = self.texts.get("partly");
            dialog.set_text(MESSAGE, heading.trim_end_matches(':'));
            self.complain(dialog, heading, text.trim_end(), Icon::Warning);
            if temporary.is_some() || self.arguments.start {
                dialog.close();
            }
            return;
        }
        self.exit = Exit::Done;
        if self.arguments.start {
            if run.is_none() && self.package.config.run.is_some() && !self.arguments.no_run {
                self.exit = Exit::Kept;
            }
            dialog.close();
            return;
        }
        self.launch(dialog, run, temporary);
    }

    /// Start what the settings name. `run` is its file, if it is the one from the archive.
    fn launch(&mut self, dialog: Dialog, run: Option<PathBuf>, temporary: Option<TempDir>) {
        let wanted = self.package.config.run.as_ref();
        let Some(name) = wanted.filter(|_| !self.arguments.no_run) else {
            return;
        };
        let started = match &run {
            Some(file) => start::start(file, &self.folder).map_err(|e| e.to_string()),
            None => Err(self.texts.get("notReplaced").to_owned()),
        };
        match started {
            Ok(started) => {
                if let Some(folder) = temporary {
                    self.after = Some(Box::new(move || started.wait_and_delete(folder)));
                }
                dialog.close();
            }
            Err(reason) => {
                self.exit = Exit::Failed;
                let heading = self.texts.fill("notStarted", &[("name", name)]);
                self.complain(dialog, &heading, &reason, Icon::Error);
                if temporary.is_some() {
                    dialog.close();
                }
            }
        }
    }

    fn complain(&self, dialog: Dialog, heading: &str, text: &str, icon: Icon) {
        let message = Message {
            title: &self.title,
            heading,
            text,
            icon,
            buttons: &[(1, self.texts.get("ok"))],
            ..Message::default()
        };
        ask(Some(dialog), &message);
    }

    fn answer(&self, dialog: Dialog, question: Question) -> Answer {
        match question {
            Question::Password { entry, wrong } => {
                Answer::Password(self.ask_password(dialog, entry.as_deref(), wrong))
            }
            Question::Exists { name, old, new } => {
                let text = self
                    .texts
                    .fill("existsDetail", &[("old", &old), ("new", &new)]);
                let message = Message {
                    title: &self.title,
                    heading: &self.texts.fill("exists", &[("name", &name)]),
                    text: &text,
                    icon: Icon::Warning,
                    buttons: &[
                        (10, self.texts.get("replace")),
                        (11, self.texts.get("keepBoth")),
                        (12, self.texts.get("skip")),
                    ],
                    links: true,
                    checkbox: Some(self.texts.get("forAll")),
                };
                let (button, for_all) = ask(Some(dialog), &message);
                let resolution = match button {
                    Some(10) => Resolution::Overwrite,
                    Some(11) => Resolution::Rename,
                    Some(12) => Resolution::Skip,
                    _ => Resolution::Cancel,
                };
                Answer::Exists(resolution, for_all)
            }
        }
    }

    fn ask_password(&self, owner: Dialog, entry: Option<&str>, wrong: bool) -> Option<Password> {
        let message = match (wrong, entry) {
            (true, _) => self.texts.get("passwordWrong").to_owned(),
            (false, Some(name)) => self.texts.fill("passwordFor", &[("name", name)]),
            (false, None) => self.texts.get("password").to_owned(),
        };
        let (width, needed) = (220, lines(&message, 200) * 9);
        let below = 10 + needed + 4;
        let control = |id, kind, area, text| Control {
            kind,
            id,
            area,
            text,
        };
        let text = |key| self.texts.get(key);
        let controls = [
            control(
                MESSAGE,
                Kind::Text,
                area(10, 10, width - 20, needed),
                &message,
            ),
            control(
                FOLDER_LABEL,
                Kind::Text,
                area(10, below, 200, 9),
                text("passwordLabel"),
            ),
            control(
                PASSWORD,
                Kind::Password,
                area(10, below + 10, width - 20, 14),
                "",
            ),
            control(
                OK,
                Kind::DefaultButton,
                area(width - 134, below + 32, 60, 14),
                text("ok"),
            ),
            control(
                CANCEL,
                Kind::Button,
                area(width - 70, below + 32, 60, 14),
                text("cancel"),
            ),
        ];
        let (font, points) = system::message_font();
        let size = (width, below + 54);
        let template = template(&self.title, size, (&font, points), &controls);
        let mut password = None;
        system::show_dialog(Some(owner), &template, &mut |dialog, event| match event {
            Event::Opened => dialog.focus(PASSWORD),
            Event::Pressed(OK) => {
                let text = dialog.text(PASSWORD).to_string_lossy().into_owned();
                if text.is_empty() {
                    dialog.focus(PASSWORD);
                } else {
                    password = Some(Password::new(text));
                    dialog.close();
                }
            }
            Event::Pressed(CANCEL) => dialog.close(),
            _ => {}
        });
        password
    }
}

/// Show the folder. Explorer gets nothing but its path.
fn open_folder(folder: &Path) {
    let windows = env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let explorer = PathBuf::from(windows).join("explorer.exe");
    if fs::metadata(folder).is_ok_and(|meta| meta.is_dir()) {
        let _ = Command::new(explorer).arg(folder).spawn();
    }
}

/// An argument in quotation marks. A backslash in front of one would hide it.
fn quoted(argument: &str) -> String {
    let backslashes = argument.len() - argument.trim_end_matches('\\').len();
    format!("\"{argument}{}\"", "\\".repeat(backslashes))
}

enum Question {
    Password {
        entry: Option<String>,
        wrong: bool,
    },
    /// A file is there already. `old` and `new` describe the two.
    Exists {
        name: String,
        old: String,
        new: String,
    },
}

enum Answer {
    Password(Option<Password>),
    /// With `true` for all others as well.
    Exists(Resolution, bool),
}

/// What the dialog and the thread know of each other.
#[derive(Default)]
struct Shared {
    progress: Mutex<Progress>,
    question: Mutex<Option<(Question, mpsc::Sender<Answer>)>>,
    /// Held while the user thinks about an answer, because several threads may ask.
    always: Mutex<Option<Resolution>>,
    /// The user has closed the question for the password.
    given_up: Mutex<bool>,
    cancel: CancelToken,
}

impl Shared {
    fn ask(&self, question: Question) -> Option<Answer> {
        let (reply, answer) = mpsc::channel();
        *lock(&self.question) = Some((question, reply));
        answer.recv().ok()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Observer for Shared {
    fn progress(&self, progress: &Progress) {
        lock(&self.progress).clone_from(progress);
    }
}

impl PasswordProvider for Shared {
    fn password(&self, request: &PasswordRequest<'_>) -> Option<Password> {
        if request.attempt >= ATTEMPTS || self.cancel.is_cancelled() {
            return None;
        }
        let question = Question::Password {
            entry: request.entry.map(str::to_owned),
            wrong: request.attempt > 0,
        };
        match self.ask(question) {
            Some(Answer::Password(Some(password))) => Some(password),
            _ => {
                *lock(&self.given_up) = true;
                None
            }
        }
    }
}

impl ConflictResolver for Shared {
    fn resolve(&self, conflict: &Conflict<'_>) -> Resolution {
        let mut always = lock(&self.always);
        if let Some(resolution) = *always {
            return resolution;
        }
        if self.cancel.is_cancelled() {
            return Resolution::Cancel;
        }
        let name = conflict.existing.file_name().unwrap_or_default();
        let question = Question::Exists {
            name: name.to_string_lossy().into_owned(),
            old: describe(conflict.existing_size, conflict.existing_modified),
            new: describe(conflict.entry.size, conflict.entry.meta.modified),
        };
        match self.ask(question) {
            Some(Answer::Exists(resolution, for_all)) => {
                *always = for_all.then_some(resolution);
                resolution
            }
            _ => Resolution::Cancel,
        }
    }
}

/// Size and date of a file.
fn describe(bytes: Option<u64>, modified: Option<Timestamp>) -> String {
    let date = modified.and_then(|time| system::date_time(to_filetime(time)));
    let parts = [bytes.map(size), date];
    parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
}
