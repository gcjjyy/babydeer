//! What the tests have in common: a folder that stands in for a computer, and somebody
//! who answers questions.

#![allow(dead_code, reason = "not every test needs all of it")]

use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use babydeer_app::{
    App,
    jobs::{Answer, ConflictAction, Control, CreateRequest, JobProgress, Listener, Question},
    options::CreateOptions,
};
use babydeer_core::{Engine, EntryKind, Password, testing::TestBox};

pub const FILE: EntryKind = EntryKind::File;

/// Gives prepared answers and remembers what happened.
#[derive(Default)]
pub struct User {
    answers: Mutex<Vec<Answer>>,
    questions: Mutex<Vec<Question>>,
    pub progress: Mutex<Vec<JobProgress>>,
}

impl User {
    pub fn with(answers: impl IntoIterator<Item = Answer>) -> Arc<Self> {
        let mut answers: Vec<_> = answers.into_iter().collect();
        answers.reverse();
        Arc::new(User {
            answers: Mutex::new(answers),
            ..User::default()
        })
    }

    pub fn questions(&self) -> Vec<Question> {
        self.questions.lock().unwrap().clone()
    }
}

impl Listener for User {
    fn progress(&self, progress: &JobProgress) {
        self.progress.lock().unwrap().push(progress.clone());
    }

    fn can_ask(&self) -> bool {
        true
    }

    fn ask(&self, question: &Question) -> Answer {
        self.questions.lock().unwrap().push(question.clone());
        let answer = self.answers.lock().unwrap().pop();
        answer.expect("a question nobody expected")
    }
}

/// Something that happens while a job is running: as soon as the first data was
/// processed, or when a password is asked for.
pub struct Meanwhile<F: Fn() + Send + Sync> {
    pub password: &'static str,
    pub happens: F,
    done: std::sync::Once,
}

impl<F: Fn() + Send + Sync> Meanwhile<F> {
    pub fn new(password: &'static str, happens: F) -> Arc<Self> {
        Arc::new(Self {
            password,
            happens,
            done: std::sync::Once::new(),
        })
    }
}

impl<F: Fn() + Send + Sync> Listener for Meanwhile<F> {
    fn progress(&self, progress: &JobProgress) {
        if progress.done_bytes > 0 {
            self.done.call_once(&self.happens);
        }
    }

    fn can_ask(&self) -> bool {
        !self.password.is_empty()
    }

    fn ask(&self, _: &Question) -> Answer {
        self.done.call_once(&self.happens);
        typed(self.password, false)
    }
}

pub fn typed(password: &str, save: bool) -> Answer {
    Answer::Password {
        password: Password::new(password),
        save,
    }
}

pub fn conflict(action: ConflictAction, all: bool) -> Answer {
    Answer::Conflict { action, all }
}

pub struct Place {
    dir: tempfile::TempDir,
    pub app: App,
}

/// On macOS it is behind a link, but a program sees the real name of the folder that it is
/// started in.
fn folder_for_temporary_files() -> PathBuf {
    let folder = std::env::temp_dir();
    match cfg!(unix) {
        true => fs::canonicalize(folder).unwrap(),
        false => folder,
    }
}

impl Place {
    pub fn new() -> Self {
        Self::with(TestBox::engine())
    }

    /// With the formats of the program besides the one for tests.
    pub fn with_all_formats() -> Self {
        let mut handlers = babydeer_formats::handlers();
        handlers.push(Arc::new(TestBox));
        Self::with(Engine::new(handlers))
    }

    fn with(engine: Engine) -> Self {
        let dir = tempfile::tempdir_in(folder_for_temporary_files()).unwrap();
        let app = App::in_folder(engine, &dir.path().join("state"));
        Place { dir, app }
    }

    /// The parts of the name are separated as the system does it.
    pub fn path(&self, name: &str) -> PathBuf {
        let parts = name.split('/');
        parts.fold(self.dir.path().to_owned(), |path, part| path.join(part))
    }

    pub fn write(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    pub fn archive(&self, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let entries: Vec<_> = files
            .iter()
            .map(|(n, c)| (*n, FILE, c.as_bytes()))
            .collect();
        self.write(name, TestBox::build(&entries))
    }

    /// An archive with a password, made by the application itself.
    pub fn locked(&self, name: &str, password: &str, files: &[(&str, &str)]) -> PathBuf {
        let folder = format!("sources-of-{name}");
        for (file, content) in files {
            self.write(&format!("{folder}/{file}"), content);
        }
        let report = self.app.create(
            &CreateRequest {
                inputs: files
                    .iter()
                    .map(|(f, _)| self.path(&folder).join(f))
                    .collect(),
                output: Some(self.path(name)),
                options: options(),
                password: Some(Password::new(password)),
                ..CreateRequest::default()
            },
            &Control::silent(),
        );
        assert!(report.error().is_none(), "{:?}", report.error());
        self.path(name)
    }

    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    pub fn files(&self, folder: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut stack = vec![self.path(folder)];
        while let Some(at) = stack.pop() {
            for item in fs::read_dir(&at).into_iter().flatten() {
                let path = item.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let inside = path.strip_prefix(self.path(folder)).unwrap();
                    names.push(inside.display().to_string().replace('\\', "/"));
                }
            }
        }
        names.sort();
        names
    }
}

pub fn options() -> CreateOptions {
    CreateOptions {
        format: "testbox".into(),
        ..CreateOptions::default()
    }
}
